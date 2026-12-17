//! Step 3b-3: the runner's slot service against the in-process fake
//! daemon: reserve, wipe orchestration, create with a slot, and info
//! (E3b.28 and E3b.29, runner half; E3b.13 with a slot).
//!
//! The fake daemon runs nothing, so each test gives it a *program*: what a
//! started wipe or check container does. The program writes the report
//! file the runner bind-mounted, through the mount's source path; the
//! workspace source and the workspace root are the same temporary
//! directory here, so that path is the file the runner reads. The slots'
//! filesystem facts come from `FakeSlotProbe` files, which a test edits to
//! unmount, resize or replace a slot. No test touches anything outside its
//! own temporary directory.

#![expect(
    clippy::too_many_lines,
    reason = "one scenario per expectation, step by step"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use stratum_node_core::{DidNostr, ImageId, WorkspaceMode};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{
    slot_container_name, BlockedEntry, ClientError, ContainerState, CreateRequest, ReserveRequest,
    Reserved, RunnerClient, SlotMarker, SlotProblem, SlotRole, WipeRequest, Wiped,
    WorkspaceEnsureRequest, WorkspaceMount, LABEL_NODE, LABEL_OWNER, LABEL_PROFILE, LABEL_ROLE,
    LABEL_RUNNER, LABEL_SLOT, ROLE_WORKSPACE, WIPE_REPORT_TARGET, WORKSPACE_TARGET,
};
use tokio::sync::oneshot;

use super::{blocking, capture_logs, daemon, did, image, lease, logs, node, raw, request, BRIDGE};
use crate::backend::{BindMount, BindOptions, ContainerSpec};
use crate::fake::{FakeBackend, FakeCgroup, LimitsMode};
use crate::profile::{build_spec, expected, mount_workspace, oneoff_spec, OneOffSources, JOB_USER};
use crate::projects::{ProjectMode, ProjectMounts};
use crate::refusal::Refusal;
use crate::server::{bind_socket, serve};
use crate::service::{Runner, RunnerConfig, StartError, WorkspaceExtras};
use crate::slots::marker::{
    Marker, MarkerDir, MarkerRead, ReportReadError, WriteStage, MARKER_VERSION,
};
use crate::slots::ops::own_image;
use crate::slots::{
    daemon_view_agrees, wipe_view_agrees, FakeSlotProbe, SlotFacts, SlotProbe, SlotProbeError,
    SlotStore, SlotTimings, SlotsConfig, SlotsStartError, EXT4_MAGIC, SLOT_OWNER_UID,
};
use crate::validate::Ceilings;
use crate::wipe::{
    CheckReport, DirectoryCheck, DirectoryWipe, Filesystem, MemberDir, MemberDirArgs, Report,
    ReportError, SlotArgs, WipeReport, REPORT_MAX_BYTES, REPORT_VERSION,
};

const TOTAL: u64 = 1_182_793_728;
const AVAIL: u64 = 1_077_936_128;
const FSID: &str = "0123456789abcdef";
const ASSIGNED_AT: u64 = 1_800_000_000;

type TestRunner = Arc<Runner<FakeBackend, FakeCgroup>>;

/// A named change to a JSON document.
type JsonChange<'a> = (&'a str, &'a dyn Fn(&mut serde_json::Value));

/// A named change to a container spec.
type SpecChange<'a> = (&'a str, &'a dyn Fn(&mut ContainerSpec));

/// A change to what a check found in a member directory, and its name.
type DirectoryChange<'a> = (&'a dyn Fn(&mut DirectoryCheck), &'a str);

/// The image of wipe and check containers in these tests.
fn wipe_image() -> ImageId {
    image(9)
}

fn healthy() -> SlotFacts {
    SlotFacts {
        mount_point: true,
        ext4: true,
        root_uid: SLOT_OWNER_UID,
        total_bytes: TOTAL,
        avail_bytes: AVAIL,
        fsid: Some(FSID.to_owned()),
        mount_id: Some(41),
    }
}

fn check_report(entries: Option<u64>) -> CheckReport {
    CheckReport {
        version: REPORT_VERSION,
        entries,
        root_uid: SLOT_OWNER_UID,
        root_mode: 0o700,
        f_type: EXT4_MAGIC,
        total_bytes: TOTAL,
        avail_bytes: AVAIL,
        fsid: Some(FSID.to_owned()),
        root_attributes: Some(0),
        root_flags: Some(0),
        directories: Vec::new(),
    }
}

/// The filesystem a wipe container names when it emptied the slot the
/// runner sees.
fn slot_filesystem() -> Filesystem {
    Filesystem {
        f_type: EXT4_MAGIC,
        fsid: Some(FSID.to_owned()),
    }
}

/// What a started one-off container does.
#[derive(Debug, Clone)]
enum Act {
    /// Writes `report` (if any) to its report file and exits with `code`.
    Exit { code: i64, report: Option<Vec<u8>> },
    /// Keeps running.
    Hang,
}

impl Act {
    fn report(report: &Report) -> Self {
        Self::Exit {
            code: 0,
            report: Some(report.to_json()),
        }
    }

    fn check(entries: Option<u64>) -> Self {
        Self::report(&Report::Check(check_report(entries)))
    }

    fn emptied(entries_removed: u64) -> Self {
        Self::report(&Report::Wipe(WipeReport::emptied(entries_removed)))
    }
}

/// One start of a one-off container, as the program saw it.
#[derive(Debug, Clone)]
struct Started {
    command: String,
    slot: String,
    /// The slot's marker file at that moment.
    marker: Option<Vec<u8>>,
    /// The report file's length and mode at that moment.
    report_len: u64,
    report_mode: u32,
}

#[derive(Debug)]
struct Script {
    check: Act,
    wipe: Act,
    started: Vec<Started>,
}

/// A workspace root in a temporary directory with two slots, the facts
/// files of both, and a fake daemon holding the job image and the wipe
/// image.
struct Site {
    dir: tempfile::TempDir,
    backend: FakeBackend,
    script: Arc<Mutex<Script>>,
}

impl Site {
    fn new() -> Self {
        capture_logs();
        let dir = tempfile::tempdir().expect("a temporary directory");
        let root = dir.path().join("ws");
        fs::create_dir(&root).expect("root");
        fs::create_dir(root.join("markers")).expect("markers");
        fs::set_permissions(root.join("markers"), fs::Permissions::from_mode(0o700)).expect("mode");
        fs::create_dir(dir.path().join("facts")).expect("facts");
        let backend = daemon();
        backend.add_image(&wipe_image(), &[]);
        let script = Arc::new(Mutex::new(Script {
            check: Act::check(Some(0)),
            wipe: Act::emptied(5),
            started: Vec::new(),
        }));
        let site = Self {
            dir,
            backend,
            script,
        };
        for slot in ["slot0", "slot1"] {
            fs::create_dir(site.root().join(slot)).expect("slot");
            site.set_facts(slot, &healthy());
        }
        let script = Arc::clone(&site.script);
        let markers = site.root().join("markers");
        site.backend.set_program(move |spec: &ContainerSpec| {
            // A job has no command of the runner's: it keeps running.
            let command = spec.cmd.first()?.clone();
            let slot = spec.labels.get(LABEL_SLOT)?.clone();
            let report = spec
                .mounts
                .iter()
                .find(|mount| mount.target == WIPE_REPORT_TARGET)?
                .source
                .clone();
            let meta = fs::metadata(&report).expect("the report file exists before the start");
            let mut script = script.lock().unwrap_or_else(PoisonError::into_inner);
            script.started.push(Started {
                command: command.clone(),
                marker: fs::read(markers.join(&slot)).ok(),
                slot,
                report_len: meta.len(),
                report_mode: meta.permissions().mode() & 0o7777,
            });
            let act = if command == "check-slot" {
                script.check.clone()
            } else {
                script.wipe.clone()
            };
            match act {
                Act::Hang => None,
                Act::Exit {
                    code,
                    report: bytes,
                } => {
                    if let Some(bytes) = bytes {
                        fs::write(&report, bytes).expect("the container writes its report");
                    }
                    Some(code)
                }
            }
        });
        site
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn facts_dir(&self) -> PathBuf {
        self.dir.path().join("facts")
    }

    /// The slot's bind source: the workspace source is the root itself.
    fn source(&self, slot: &str) -> String {
        format!("{}/{slot}", self.root().display())
    }

    fn config(&self) -> SlotsConfig {
        let root = self.root();
        SlotsConfig::from_flags(
            "slot0,slot1",
            &root,
            Some(root.to_str().expect("a UTF-8 path")),
            Some(wipe_image()),
        )
        .expect("valid flags")
    }

    fn timings() -> SlotTimings {
        SlotTimings {
            poll: Duration::from_millis(5),
            check_wait: Duration::from_millis(300),
            wipe_wait: Duration::from_millis(300),
        }
    }

    async fn runner_with(&self, probe: Box<dyn SlotProbe>) -> TestRunner {
        let store = SlotStore::open(self.config(), probe, wipe_image())
            .expect("the workspace root passes the start checks")
            .with_timings(Self::timings());
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let cgroup = FakeCgroup::new(&self.backend);
        Arc::new(
            Runner::start_with_slots(config, self.backend.clone(), cgroup, store)
                .await
                .expect("the runner starts"),
        )
    }

    async fn runner(&self) -> TestRunner {
        self.runner_with(Box::new(FakeSlotProbe::new(self.facts_dir())))
            .await
    }

    /// A runner that also starts workspace workers, from `image(1)`, with
    /// `extras`.
    async fn workspace_runner(&self, extras: WorkspaceExtras) -> TestRunner {
        self.workspace_runner_with(extras, ProjectMounts::default())
            .await
    }

    /// [`Site::workspace_runner`] with the operator's project mounts.
    async fn workspace_runner_with(
        &self,
        extras: WorkspaceExtras,
        projects: ProjectMounts,
    ) -> TestRunner {
        self.workspace_runner_of_image(extras, projects, image(1))
            .await
    }

    /// [`Site::workspace_runner_with`] starting workers from `image`.
    async fn workspace_runner_of_image(
        &self,
        extras: WorkspaceExtras,
        projects: ProjectMounts,
        workspace_image: ImageId,
    ) -> TestRunner {
        let store = SlotStore::open(
            self.config(),
            Box::new(FakeSlotProbe::new(self.facts_dir())),
            wipe_image(),
        )
        .expect("the workspace root passes the start checks")
        .with_timings(Self::timings());
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let cgroup = FakeCgroup::new(&self.backend);
        Arc::new(
            Runner::start_with_slots(config, self.backend.clone(), cgroup, store)
                .await
                .expect("the runner starts")
                .with_workspace_image(Some(workspace_image))
                .with_workspace_extras(extras)
                .with_project_mounts(projects),
        )
    }

    /// [`Site::workspace_runner`] with the model gateway's and the shared
    /// memory's per-member directories named.
    async fn workspace_runner_with_member_dirs(&self) -> TestRunner {
        let store = SlotStore::open(
            self.config(),
            Box::new(FakeSlotProbe::new(self.facts_dir())),
            wipe_image(),
        )
        .expect("the workspace root passes the start checks")
        .with_timings(Self::timings());
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let cgroup = FakeCgroup::new(&self.backend);
        Arc::new(
            Runner::start_with_slots(config, self.backend.clone(), cgroup, store)
                .await
                .expect("the runner starts")
                .with_workspace_image(Some(image(1)))
                .with_workspace_gateway_dir(Some("/srv/gw".to_owned()))
                .with_workspace_memory_dir(Some("/srv/mem".to_owned())),
        )
    }

    fn set_facts(&self, slot: &str, facts: &SlotFacts) {
        fs::write(
            self.facts_dir().join(format!("{slot}.json")),
            serde_json::to_vec(facts).expect("serialises"),
        )
        .expect("facts");
    }

    fn edit_facts(&self, slot: &str, change: impl FnOnce(&mut SlotFacts)) {
        let mut facts = healthy();
        change(&mut facts);
        self.set_facts(slot, &facts);
    }

    fn marker_path(&self, slot: &str) -> PathBuf {
        self.root().join("markers").join(slot)
    }

    fn marker_bytes(&self, slot: &str) -> Option<Vec<u8>> {
        fs::read(self.marker_path(slot)).ok()
    }

    fn marker(&self, slot: &str) -> Option<Marker> {
        self.marker_bytes(slot)
            .map(|bytes| serde_json::from_slice(&bytes).expect("the marker file is a marker"))
    }

    fn plant_marker(&self, marker: &Marker) {
        fs::write(
            self.marker_path(&marker.slot),
            serde_json::to_vec(marker).expect("serialises"),
        )
        .expect("marker");
    }

    fn set_check(&self, act: Act) {
        self.script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check = act;
    }

    fn set_wipe(&self, act: Act) {
        self.script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wipe = act;
    }

    fn started(&self) -> Vec<Started> {
        self.script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .started
            .clone()
    }

    fn creates(&self) -> usize {
        self.backend.created_specs().len()
    }

    /// Puts a job container of `owner` in place, as an earlier create
    /// would have left it.
    fn job(&self, owner: DidNostr, lease: LeaseId, state: ContainerState) -> String {
        let spec = build_spec(&node(), BRIDGE, &request(owner, lease));
        let name = spec.name.clone();
        self.backend.adopt(spec, state);
        name
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

/// One raw request, made off the async runtime so the served runner can
/// answer it.
async fn post(socket: &Path, target: &str, body: &[u8]) -> (u16, String) {
    let (socket, target, body) = (socket.to_path_buf(), target.to_owned(), body.to_vec());
    blocking(move || raw(&socket, "POST", &target, Some(&body))).await
}

/// A marker of this node for `owner` and `generation` on `slot`.
fn marker_for(slot: &str, owner: DidNostr, generation: u64) -> Marker {
    Marker {
        version: MARKER_VERSION,
        node: node(),
        slot: slot.to_owned(),
        owner: Some(owner),
        generation: Some(generation),
        total_bytes: TOTAL,
        usable_bytes: AVAIL,
        assigned_at: ASSIGNED_AT,
        wipe_begun_at: None,
        fsid: Some(FSID.to_owned()),
    }
}

fn reserve_for(owner: DidNostr, generation: u64) -> ReserveRequest {
    ReserveRequest {
        owner,
        generation,
        min_usable_bytes: 1_073_741_824,
    }
}

fn expect(owner: DidNostr, generation: u64) -> WipeRequest {
    WipeRequest {
        expect: Some(SlotMarker { owner, generation }),
        quarantined: false,
    }
}

const QUARANTINED: WipeRequest = WipeRequest {
    expect: None,
    quarantined: true,
};

/// A create for `owner` in generation 1 (the test request's) mounting
/// `slot`.
fn create_with(owner: DidNostr, lease: LeaseId, slot: &str, mode: WorkspaceMode) -> CreateRequest {
    let mut request = request(owner, lease);
    request.workspace = Some(WorkspaceMount {
        slot: slot.to_owned(),
        mode,
    });
    request
}

#[track_caller]
fn assert_refused(refusal: &Refusal, status: u16, code: &str, field: Option<&str>) {
    assert_eq!(
        (refusal.status, refusal.code, refusal.field),
        (status, code, field),
        "{refusal:?}"
    );
}

#[track_caller]
fn assert_mismatch(refusal: &Refusal, field: &str) {
    assert_refused(refusal, 409, "workspace_mismatch", Some(field));
}

// ---------------------------------------------------------------------
// E3b.28: reserve
// ---------------------------------------------------------------------

#[tokio::test]
async fn e3b_28_reserve_checks_mount_ext4_owner_and_emptiness_then_writes_the_marker() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = reserve_for(did(2), 3);

    // The filesystem checks come first: a slot that fails one is refused
    // before any container is made, so nothing ever binds the directory
    // beneath an unmounted slot.
    let unmounted: fn(&mut SlotFacts) = |facts| facts.mount_point = false;
    let other_type: fn(&mut SlotFacts) = |facts| facts.ext4 = false;
    let other_owner: fn(&mut SlotFacts) = |facts| facts.root_uid = 0;
    for (change, field) in [
        (unmounted, "not_mounted"),
        (other_type, "not_ext4"),
        (other_owner, "wrong_owner"),
    ] {
        site.edit_facts("slot0", change);
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, field);
        assert_eq!(site.creates(), 0, "{field}: no container was made");
        assert_eq!(site.marker_bytes("slot0"), None, "{field}: no marker");
    }
    fs::remove_file(site.facts_dir().join("slot0.json")).expect("remove the facts");
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_mismatch(&refusal, "unreadable");
    assert_eq!(
        site.creates(),
        0,
        "a slot that cannot be examined is not checked further"
    );
    site.set_facts("slot0", &healthy());

    // Then emptiness, as a container of the job user sees the slot.
    for (entries, what) in [
        (Some(3), "three entries"),
        (Some(1), "one entry"),
        (None, "an unreadable root"),
    ] {
        site.set_check(Act::check(entries));
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, "not_empty");
        assert_eq!(site.marker_bytes("slot0"), None, "{what}: no marker");
    }
    let checks_so_far = site.creates();
    assert_eq!(checks_so_far, 3, "one check container per attempt");
    assert_eq!(
        site.backend.container_count(),
        0,
        "every check container was removed"
    );

    // A healthy, empty slot is reserved.
    site.set_check(Act::check(Some(0)));
    let started_at = unix_now();
    let reserved = runner.reserve("slot0", &ask).await.expect("reserved");
    assert_eq!(
        reserved,
        Reserved {
            slot: "slot0".to_owned(),
            total_bytes: TOTAL,
            usable_bytes: AVAIL,
        },
        "the sizes measured with the slot empty"
    );
    let marker = site.marker("slot0").expect("the marker was written");
    assert_eq!(marker.version, MARKER_VERSION, "version");
    assert_eq!(marker.node, node(), "this node");
    assert_eq!(marker.slot, "slot0", "the slot");
    assert_eq!(
        marker.identity(),
        Some(SlotMarker {
            owner: did(2),
            generation: 3
        }),
        "the owner and generation asked for"
    );
    assert_eq!(
        (marker.total_bytes, marker.usable_bytes),
        (TOTAL, AVAIL),
        "sizes"
    );
    assert_eq!(
        marker.fsid.as_deref(),
        Some(FSID),
        "the filesystem's identity"
    );
    assert_eq!(marker.wipe_begun_at, None, "no wipe");
    assert!(
        marker.assigned_at >= started_at && marker.assigned_at <= unix_now(),
        "written now: {marker:?}"
    );
    let mode = fs::metadata(site.marker_path("slot0"))
        .expect("marker")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o600, "the marker is the runner's alone");
    let text = String::from_utf8(site.marker_bytes("slot0").expect("marker")).expect("UTF-8");
    assert!(
        text.contains(&format!("\"node\":\"{}\"", node()))
            && text.contains(&format!("\"owner\":\"{}\"", did(2).to_hex())),
        "the node is a DID and the owner 64 hex digits: {text}"
    );

    let check = site.started().pop().expect("a check ran");
    assert_eq!(check.command, "check-slot", "the check, never the wipe");
    assert_eq!(check.slot, "slot0", "on the slot asked for");
    assert_eq!(
        check.marker, None,
        "the marker is written only after the check"
    );
    assert_eq!(
        site.marker_bytes("slot1"),
        None,
        "the other slot is untouched"
    );
    assert_eq!(
        site.backend.container_count(),
        0,
        "the check container was removed"
    );

    // A slot that is not the runner's.
    for slot in ["slot2", "markers", "reports", "../slot0", ""] {
        let refusal = runner.reserve(slot, &ask).await.expect_err("refused");
        assert_refused(&refusal, 404, "not_found", None);
    }
}

#[tokio::test]
async fn e3b_28_reserve_is_idempotent_for_the_same_owner_and_generation() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = reserve_for(did(2), 3);
    let first = runner.reserve("slot0", &ask).await.expect("reserved");
    let written = site.marker_bytes("slot0").expect("marker");
    let creates = site.creates();

    // The owner has since written to the slot: less is available, and it
    // is no longer empty. The answer is still the marker's.
    site.edit_facts("slot0", |facts| facts.avail_bytes = 4096);
    site.set_check(Act::check(Some(40)));
    let again = runner
        .reserve("slot0", &ask)
        .await
        .expect("the same answer");
    assert_eq!(again, first, "the sizes recorded at the reservation");
    assert_eq!(site.creates(), creates, "no second check container");
    assert_eq!(
        site.marker_bytes("slot0").as_ref(),
        Some(&written),
        "the marker is not rewritten"
    );
    // Even a larger minimum: the slot is already this owner's.
    let larger = ReserveRequest {
        min_usable_bytes: u64::MAX,
        ..ask
    };
    assert_eq!(
        runner.reserve("slot0", &larger).await.expect("answered"),
        first,
        "the minimum is checked when the marker is written, not after"
    );

    // But the filesystem is checked again, against the marker's record.
    let unmounted: fn(&mut SlotFacts) = |facts| facts.mount_point = false;
    let resized: fn(&mut SlotFacts) = |facts| facts.total_bytes += 4096;
    let replaced: fn(&mut SlotFacts) = |facts| facts.fsid = Some("ffffffffffffffff".to_owned());
    let anonymous: fn(&mut SlotFacts) = |facts| facts.fsid = None;
    for (change, field) in [
        (unmounted, "not_mounted"),
        (resized, "size_changed"),
        (replaced, "filesystem_changed"),
        (anonymous, "filesystem_changed"),
    ] {
        site.edit_facts("slot0", change);
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, field);
        assert_eq!(
            site.marker_bytes("slot0").as_ref(),
            Some(&written),
            "{field}: the marker stays"
        );
    }
    assert_eq!(site.creates(), creates, "and no container was made");
}

#[tokio::test]
async fn e3b_28_reserve_refuses_another_owners_marker() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = reserve_for(did(2), 3);

    let mut wipe_begun = marker_for("slot0", did(2), 3);
    wipe_begun.wipe_begun_at = Some(ASSIGNED_AT + 1);
    let mut wipe_only = marker_for("slot0", did(2), 3);
    wipe_only.owner = None;
    wipe_only.generation = None;
    wipe_only.wipe_begun_at = Some(ASSIGNED_AT + 1);
    let mut other_node = marker_for("slot0", did(2), 3);
    other_node.node = did(4);
    for (marker, field, what) in [
        (marker_for("slot0", did(3), 3), "marker", "another owner"),
        (
            marker_for("slot0", did(2), 2),
            "marker",
            "an earlier generation",
        ),
        (
            marker_for("slot0", did(2), 4),
            "marker",
            "a later generation",
        ),
        (wipe_begun, "marker", "the same owner with a wipe begun"),
        (wipe_only, "marker", "a wipe-only marker"),
        (other_node, "marker_other_node", "another node's marker"),
    ] {
        site.plant_marker(&marker);
        let before = site.marker_bytes("slot0");
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, field);
        assert_eq!(
            site.marker_bytes("slot0"),
            before,
            "{what}: the marker is not replaced"
        );
    }

    // Anything at the marker's name that is not a marker is never read as
    // "no marker".
    for (content, what) in [
        (b"".to_vec(), "an empty file"),
        (b"{\"version\":1".to_vec(), "a torn file"),
        (vec![b' '; 5000], "a file over 4096 bytes"),
    ] {
        fs::write(site.marker_path("slot0"), &content).expect("plant");
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, "marker_unreadable");
        assert_eq!(
            site.marker_bytes("slot0"),
            Some(content),
            "{what}: left as it was"
        );
    }
    fs::remove_file(site.marker_path("slot0")).expect("remove");
    let elsewhere = site.dir.path().join("elsewhere");
    fs::write(
        &elsewhere,
        serde_json::to_vec(&marker_for("slot0", did(2), 3)).expect("serialises"),
    )
    .expect("a marker outside the markers directory");
    std::os::unix::fs::symlink(&elsewhere, site.marker_path("slot0")).expect("link");
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_mismatch(&refusal, "marker_unreadable");
    assert!(
        fs::symlink_metadata(site.marker_path("slot0"))
            .expect("link")
            .file_type()
            .is_symlink(),
        "a link at the marker's name is not followed, even to a marker that would match"
    );
    fs::remove_file(site.marker_path("slot0")).expect("remove");
    fs::create_dir(site.marker_path("slot0")).expect("a directory at the marker's name");
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_mismatch(&refusal, "marker_unreadable");

    assert_eq!(site.creates(), 0, "no refusal made a container");
}

#[tokio::test]
async fn e3b_28_a_slot_below_the_minimum_is_refused_without_a_marker() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = ReserveRequest {
        owner: did(2),
        generation: 3,
        min_usable_bytes: AVAIL + 1,
    };
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_refused(&refusal, 409, "slot_too_small", None);
    assert_eq!(site.marker_bytes("slot0"), None, "no marker was written");
    assert_eq!(
        site.backend.container_count(),
        0,
        "the check container was removed"
    );

    // The usable size is read after the check, not before it.
    site.edit_facts("slot0", |facts| facts.avail_bytes = AVAIL + 1);
    let reserved = runner
        .reserve("slot0", &ask)
        .await
        .expect("exactly the minimum");
    assert_eq!(reserved.usable_bytes, AVAIL + 1, "the size now");
    assert_eq!(
        site.marker("slot0").expect("marker").usable_bytes,
        AVAIL + 1,
        "and it is what the marker records"
    );
}

/// A probe that reads the facts files and compares the daemon's view for
/// real, as the shipped probe does.
#[derive(Debug)]
struct ComparingProbe(FakeSlotProbe);

impl SlotProbe for ComparingProbe {
    fn inspect(&self, slot: &str) -> Result<SlotFacts, SlotProbeError> {
        self.0.inspect(slot)
    }

    fn daemon_view_agrees(&self, facts: &SlotFacts, report: &CheckReport) -> bool {
        daemon_view_agrees(facts, report)
    }

    fn wipe_view_agrees(&self, facts: &SlotFacts, report: &WipeReport) -> bool {
        wipe_view_agrees(facts, report)
    }
}

#[tokio::test]
async fn e3b_28_a_daemon_view_that_differs_refuses_the_reservation() {
    let site = Site::new();
    let probe = ComparingProbe(FakeSlotProbe::new(site.facts_dir()));
    let runner = site.runner_with(Box::new(probe)).await;
    let ask = reserve_for(did(2), 3);

    // The container saw an empty directory, but not the filesystem the
    // runner checked: the daemon resolved the slot's path to something
    // else (the directory beneath an unmounted slot, say).
    let tmpfs: fn(&mut CheckReport) = |report| report.f_type = 0x0102_1994;
    let other_size: fn(&mut CheckReport) = |report| report.total_bytes = TOTAL - 4096;
    let other_fs: fn(&mut CheckReport) = |report| report.fsid = Some("ffffffffffffffff".to_owned());
    for (change, what) in [
        (tmpfs, "another filesystem type"),
        (other_size, "another size"),
        (other_fs, "another filesystem of the same size"),
    ] {
        let mut report = check_report(Some(0));
        change(&mut report);
        site.set_check(Act::report(&Report::Check(report)));
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, "daemon_view_differs");
        assert_eq!(site.marker_bytes("slot0"), None, "{what}: no marker");
    }

    // The slot changed under the check itself.
    site.set_check(Act::check(Some(0)));
    let script = Arc::clone(&site.script);
    let facts = site.facts_dir().join("slot0.json");
    let resized = serde_json::to_vec(&SlotFacts {
        total_bytes: TOTAL + 4096,
        ..healthy()
    })
    .expect("serialises");
    site.backend.set_program(move |spec: &ContainerSpec| {
        let report = &spec
            .mounts
            .iter()
            .find(|m| m.target == WIPE_REPORT_TARGET)?
            .source;
        fs::write(&facts, &resized).expect("resize the slot during the check");
        let act = script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check
            .clone();
        let Act::Exit {
            code,
            report: Some(bytes),
        } = act
        else {
            return None;
        };
        fs::write(report, bytes).expect("report");
        Some(code)
    });
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_mismatch(&refusal, "size_changed");
    assert_eq!(
        site.marker_bytes("slot0"),
        None,
        "no marker for a slot that changed"
    );
}

#[tokio::test]
async fn e3b_28_a_check_container_without_a_report_reserves_nothing() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = reserve_for(did(2), 3);
    let emptied = Report::Wipe(WipeReport::emptied(0)).to_json();
    let good = Report::Check(check_report(Some(0))).to_json();
    for (act, what) in [
        (
            Act::Exit {
                code: 2,
                report: None,
            },
            "exit 2 and no report",
        ),
        (
            Act::Exit {
                code: 0,
                report: None,
            },
            "exit 0 and an empty file",
        ),
        (
            Act::Exit {
                code: 0,
                report: Some(b"{\"mode\":\"check\"".to_vec()),
            },
            "a torn report",
        ),
        (
            Act::Exit {
                code: 0,
                report: Some(emptied),
            },
            "a wipe's report",
        ),
        (
            Act::Exit {
                code: 137,
                report: Some(good),
            },
            "a killed container, whatever its file holds",
        ),
    ] {
        site.set_check(act);
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_refused(&refusal, 502, "daemon_error", None);
        assert_eq!(site.marker_bytes("slot0"), None, "{what}: no marker");
        assert_eq!(
            site.backend.container_count(),
            0,
            "{what}: the container is removed"
        );
    }

    // One that never finishes is killed and removed when the wait ends.
    site.set_check(Act::Hang);
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_refused(&refusal, 502, "daemon_error", None);
    assert_eq!(site.marker_bytes("slot0"), None, "no marker");
    assert_eq!(
        site.backend.container_count(),
        0,
        "the check container was killed and removed"
    );
    assert_eq!(
        fs::read_dir(site.root().join("markers/reports"))
            .expect("reports")
            .count(),
        1,
        "only the unfinished check's report file is left, for the next run to replace"
    );

    // The slot is free again for a reserve that works.
    site.set_check(Act::check(Some(0)));
    runner.reserve("slot0", &ask).await.expect("reserved");
}

// ---------------------------------------------------------------------
// E3b.28: create with a slot
// ---------------------------------------------------------------------

#[tokio::test]
async fn e3b_28_create_mounts_the_slot_only_when_the_marker_matches() {
    let site = Site::new();
    let runner = site.runner().await;

    // No marker: the slot is nobody's.
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "marker");

    // The test request is generation 1.
    let mut wipe_begun = marker_for("slot0", did(2), 1);
    wipe_begun.wipe_begun_at = Some(ASSIGNED_AT);
    let mut wipe_only = wipe_begun.clone();
    wipe_only.owner = None;
    wipe_only.generation = None;
    let mut other_node = marker_for("slot0", did(2), 1);
    other_node.node = did(4);
    for (marker, field, what) in [
        (
            marker_for("slot0", did(3), 1),
            "marker",
            "another owner's slot",
        ),
        (
            marker_for("slot0", did(2), 2),
            "marker",
            "the owner's next generation",
        ),
        (
            marker_for("slot0", did(2), 0),
            "marker",
            "the owner's earlier generation",
        ),
        (wipe_begun, "marker", "a slot being wiped"),
        (wipe_only, "marker", "a wipe-only marker"),
        (other_node, "marker_other_node", "another node's marker"),
    ] {
        site.plant_marker(&marker);
        let refusal = runner
            .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
            .await
            .expect_err("refused");
        assert_mismatch(&refusal, field);
        assert_eq!(site.creates(), 0, "{what}: no container was made");
    }
    fs::write(site.marker_path("slot0"), b"not a marker").expect("plant");
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "marker_unreadable");

    // A slot the runner does not have, or a workspace without a mode, is
    // a malformed request, not a mismatch.
    site.plant_marker(&marker_for("slot0", did(2), 1));
    for (slot, mode) in [
        ("slot2", WorkspaceMode::Write),
        ("markers", WorkspaceMode::Write),
        ("slot0", WorkspaceMode::None),
    ] {
        let refusal = runner
            .create(create_with(did(2), lease(1), slot, mode))
            .await
            .expect_err("refused");
        assert_refused(&refusal, 400, "bad_request", Some("workspace"));
    }
    // The marker is for slot0 only.
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot1", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "marker");
    assert_eq!(site.creates(), 0, "nothing was created by any refusal");

    // The owner's own slot, in the owner's generation.
    let created = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(created.state, ContainerState::Running, "running");
    assert!(created.limits_verified, "limits verified as for any job");
    let spec = site.backend.created_specs().pop().expect("one create");
    let workspace: Vec<_> = spec
        .mounts
        .iter()
        .filter(|mount| mount.target == WORKSPACE_TARGET)
        .collect();
    assert_eq!(workspace.len(), 1, "one workspace mount: {:?}", spec.mounts);
    assert_eq!(
        workspace[0].source,
        site.source("slot0"),
        "the owner's slot"
    );
    assert_eq!(
        spec.labels.get(LABEL_SLOT).map(String::as_str),
        Some("slot0"),
        "labelled with the slot"
    );
    assert!(
        !spec
            .mounts
            .iter()
            .any(|mount| mount.source.contains("markers")),
        "the markers directory is never mounted: {:?}",
        spec.mounts
    );
    let listed = runner.list(Some(&did(2))).await.expect("listed");
    assert_eq!(
        listed.containers[0].slot.as_deref(),
        Some("slot0"),
        "the container list names the slot"
    );

    // The same create again is the same container; another slot under
    // the same lease is another identity.
    let again = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("the same container");
    assert_eq!(again.id, created.id, "idempotent");
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Read))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "container_identity_conflict", None);
    let refusal = runner
        .create(request(did(2), lease(1)))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "container_identity_conflict", None);

    // A job without a workspace has neither the mount nor the label.
    runner
        .create(request(did(3), lease(2)))
        .await
        .expect("created");
    let plain = site.backend.created_specs().pop().expect("a create");
    assert_eq!(plain.mounts.len(), 1, "the lease directory alone");
    assert!(!plain.labels.contains_key(LABEL_SLOT), "no slot label");
    let listed = runner.list(Some(&did(3))).await.expect("listed");
    assert_eq!(listed.containers[0].slot, None, "no slot listed");
}

#[tokio::test]
async fn e3b_28_create_refuses_an_unmounted_non_ext4_or_resized_slot() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 1));

    let unmounted: fn(&mut SlotFacts) = |facts| facts.mount_point = false;
    let other_type: fn(&mut SlotFacts) = |facts| facts.ext4 = false;
    let other_owner: fn(&mut SlotFacts) = |facts| facts.root_uid = 1000;
    let resized: fn(&mut SlotFacts) = |facts| facts.total_bytes -= 4096;
    let replaced: fn(&mut SlotFacts) = |facts| facts.fsid = Some("ffffffffffffffff".to_owned());
    for (change, field) in [
        (unmounted, "not_mounted"),
        (other_type, "not_ext4"),
        (other_owner, "wrong_owner"),
        (resized, "size_changed"),
        (replaced, "filesystem_changed"),
    ] {
        site.edit_facts("slot0", change);
        let refusal = runner
            .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
            .await
            .expect_err("refused");
        assert_mismatch(&refusal, field);
        assert_eq!(
            SlotProblem::from_name(field).map(SlotProblem::is_filesystem),
            Some(true),
            "{field} is a filesystem problem, which the controller reads from the field"
        );
    }
    fs::remove_file(site.facts_dir().join("slot0.json")).expect("remove the facts");
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "unreadable");
    assert_eq!(
        site.creates(),
        0,
        "no job was started on a slot that is not the marker's filesystem"
    );
    assert_eq!(
        site.marker("slot0"),
        Some(marker_for("slot0", did(2), 1)),
        "the marker is left for the administrator"
    );

    // The slot is checked at every create: once it is back, the job runs.
    site.set_facts("slot0", &healthy());
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
}

#[tokio::test]
async fn e3b_28_the_slot_is_read_only_unless_the_mode_is_write() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    for (mode, lease, read_only) in [
        (WorkspaceMode::Read, lease(1), true),
        (WorkspaceMode::Write, lease(2), false),
    ] {
        runner
            .create(create_with(did(2), lease, "slot0", mode))
            .await
            .expect("created");
        let spec = site.backend.created_specs().pop().expect("a create");
        let mount = spec
            .mounts
            .iter()
            .find(|mount| mount.target == WORKSPACE_TARGET)
            .expect("the workspace mount");
        assert_eq!(mount.read_only, read_only, "{mode:?}");
        let profile = expected(&spec);
        let made = profile
            .effective_mounts
            .iter()
            .find(|mount| mount.target == WORKSPACE_TARGET)
            .expect("in the profile");
        assert_eq!(
            made.read_only, read_only,
            "{mode:?} in the normalised profile"
        );
    }
}

#[test]
fn e3b_13_the_slot_is_the_only_added_bind_mount() {
    let plain = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
    let mut with_slot = plain.clone();
    mount_workspace(
        &mut with_slot,
        "slot1",
        "/srv/stratum/workspaces/slot1",
        WorkspaceMode::Read,
    );

    let added: Vec<_> = with_slot
        .mounts
        .iter()
        .filter(|mount| !plain.mounts.contains(mount))
        .collect();
    assert_eq!(added.len(), 1, "one mount added: {added:?}");
    assert_eq!(added[0].source, "/srv/stratum/workspaces/slot1", "the slot");
    assert_eq!(added[0].target, "/workspace", "at /workspace");
    assert!(added[0].read_only, "read-only for mode read");
    assert_eq!(
        with_slot.mounts.len(),
        2,
        "the lease directory and the slot"
    );
    assert_eq!(
        with_slot.mounts[0], plain.mounts[0],
        "the lease mount is unchanged"
    );

    assert_eq!(
        expected(&plain).differences(&expected(&with_slot)),
        vec!["mounts", "effective_mounts"],
        "nothing else in the profile changes: same user, capabilities, network, tmpfs, limits"
    );
    let mut labels = with_slot.labels.clone();
    assert_eq!(
        labels.remove(LABEL_SLOT).as_deref(),
        Some("slot1"),
        "the slot label is added"
    );
    assert_eq!(labels, plain.labels, "and no other label changes");
    assert!(
        with_slot.cmd.is_empty(),
        "a job runs its image's own command"
    );
    assert_eq!(
        with_slot.env.names(),
        plain.env.names(),
        "the same environment"
    );
    assert_eq!(
        with_slot.labels.get(LABEL_PROFILE).map(String::as_str),
        Some("job/1"),
        "still the job profile"
    );
}

// ---------------------------------------------------------------------
// E3b.28: info
// ---------------------------------------------------------------------

#[tokio::test]
async fn e3b_28_info_reports_markers_problems_and_wiping() {
    let site = Site::new();
    let runner = site.runner().await;
    let slot = |name: &str| {
        let runner = Arc::clone(&runner);
        let name = name.to_owned();
        async move {
            let info = runner.info().await.expect("info");
            assert_eq!(
                info.slots
                    .iter()
                    .map(|s| s.slot.as_str())
                    .collect::<Vec<_>>(),
                ["slot0", "slot1"],
                "every configured slot, by name"
            );
            info.slots
                .into_iter()
                .find(|slot| slot.slot == name)
                .expect("listed")
        }
    };

    // Unmarked and healthy: a candidate, with its usable size now.
    let fresh = slot("slot1").await;
    assert_eq!(fresh.total_bytes, TOTAL, "total");
    assert_eq!(fresh.usable_bytes, Some(AVAIL), "usable now");
    assert_eq!(fresh.marker, None, "no marker");
    assert!(!fresh.wiping, "not wiping");
    assert_eq!(fresh.problem, None, "no problem");

    // Reserved: the marker, and the usable size it recorded.
    runner
        .reserve("slot0", &reserve_for(did(2), 3))
        .await
        .expect("reserved");
    site.edit_facts("slot0", |facts| facts.avail_bytes = 4096);
    let reserved = slot("slot0").await;
    assert_eq!(
        reserved.marker,
        Some(SlotMarker {
            owner: did(2),
            generation: 3
        }),
        "the marker's owner and generation"
    );
    assert_eq!(
        reserved.usable_bytes,
        Some(AVAIL),
        "the size measured at the reservation, not what is left"
    );
    assert_eq!(reserved.problem, None, "no problem");

    // Filesystem problems, against the marker's record.
    site.edit_facts("slot0", |facts| facts.total_bytes += 1);
    let resized = slot("slot0").await;
    assert_eq!(resized.problem, Some(SlotProblem::SizeChanged), "resized");
    assert!(resized.marker.is_some(), "the marker is still reported");
    site.edit_facts("slot0", |facts| {
        facts.fsid = Some("ffffffffffffffff".to_owned());
    });
    assert_eq!(
        slot("slot0").await.problem,
        Some(SlotProblem::FilesystemChanged),
        "another filesystem of the same size"
    );
    site.edit_facts("slot1", |facts| facts.mount_point = false);
    let unmounted = slot("slot1").await;
    assert_eq!(
        unmounted.problem,
        Some(SlotProblem::NotMounted),
        "unmounted"
    );
    assert_eq!(unmounted.usable_bytes, None, "never offered as a candidate");
    site.edit_facts("slot1", |facts| facts.ext4 = false);
    assert_eq!(
        slot("slot1").await.problem,
        Some(SlotProblem::NotExt4),
        "not ext4"
    );
    site.edit_facts("slot1", |facts| facts.root_uid = 0);
    assert_eq!(
        slot("slot1").await.problem,
        Some(SlotProblem::WrongOwner),
        "owner"
    );
    fs::remove_file(site.facts_dir().join("slot1.json")).expect("remove the facts");
    let unreadable = slot("slot1").await;
    assert_eq!(
        unreadable.problem,
        Some(SlotProblem::Unreadable),
        "unreadable"
    );
    assert_eq!(unreadable.total_bytes, 0, "no size");
    assert_eq!(unreadable.usable_bytes, None, "no usable size");
    site.set_facts("slot0", &healthy());
    site.set_facts("slot1", &healthy());

    // Marker problems.
    fs::write(site.marker_path("slot1"), b"{").expect("plant");
    let torn = slot("slot1").await;
    assert_eq!(
        torn.problem,
        Some(SlotProblem::MarkerUnreadable),
        "a torn marker"
    );
    assert_eq!(torn.marker, None, "names nobody");
    assert_eq!(torn.usable_bytes, None, "not a candidate");
    let mut foreign = marker_for("slot1", did(2), 3);
    foreign.node = did(4);
    site.plant_marker(&foreign);
    let other = slot("slot1").await;
    assert_eq!(
        other.problem,
        Some(SlotProblem::MarkerOtherNode),
        "another node"
    );
    assert_eq!(
        other.marker, None,
        "another node's owner is not reported as ours"
    );
    // An unmounted slot with a bad marker: the filesystem comes first.
    site.edit_facts("slot1", |facts| facts.mount_point = false);
    assert_eq!(
        slot("slot1").await.problem,
        Some(SlotProblem::NotMounted),
        "order"
    );
    site.set_facts("slot1", &healthy());

    // A wipe begun: the marker still names its owner, so the key's
    // re-admission stays refused.
    let mut begun = marker_for("slot1", did(3), 7);
    begun.wipe_begun_at = Some(ASSIGNED_AT);
    site.plant_marker(&begun);
    let wiping = slot("slot1").await;
    assert!(wiping.wiping, "a wipe begun");
    assert_eq!(
        wiping.marker,
        Some(SlotMarker {
            owner: did(3),
            generation: 7
        }),
        "the owner is still named"
    );
    // A wipe-only marker names nobody and is still wiping.
    begun.owner = None;
    begun.generation = None;
    site.plant_marker(&begun);
    let anonymous = slot("slot1").await;
    assert!(anonymous.wiping, "wiping");
    assert_eq!(anonymous.marker, None, "nobody named");
    assert_eq!(anonymous.usable_bytes, None, "not a candidate");
    assert_eq!(anonymous.problem, None, "and not a problem");

    // A wipe that is running is reported while it runs.
    site.set_wipe(Act::Hang);
    let waiting = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.wipe("slot0", &expect(did(2), 3)).await })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    let running = slot("slot0").await;
    assert!(running.wiping, "the running wipe");
    assert!(running.marker.is_some(), "its owner still named");
    let refused = waiting
        .await
        .expect("joined")
        .expect_err("the wait ran out");
    assert_eq!(refused.refusal.code, "wipe_running", "{refused:?}");
    assert!(
        slot("slot0").await.wiping,
        "and after the call gave up waiting"
    );
}

#[tokio::test]
async fn e3b_28_a_runner_without_slots_lists_none_and_refuses_every_slot_call() {
    let backend = daemon();
    let runner = super::runner_on(node(), &backend).await;
    assert!(
        runner.info().await.expect("info").slots.is_empty(),
        "no slots, as before Step 3b-3"
    );
    let refusal = runner
        .reserve("slot0", &reserve_for(did(2), 3))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 404, "not_found", None);
    let refused = runner
        .wipe("slot0", &QUARANTINED)
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 404, "not_found", None);
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 400, "bad_request", Some("workspace"));
    assert_eq!(backend.created_specs().len(), 0, "nothing was created");
}

// ---------------------------------------------------------------------
// E3b.28: the marker file
// ---------------------------------------------------------------------

/// A markers directory in a temporary directory.
fn marker_dir() -> (tempfile::TempDir, MarkerDir) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    fs::create_dir(dir.path().join("markers")).expect("markers");
    let root = fs::File::open(dir.path()).expect("the root");
    let markers = MarkerDir::open(&root).expect("opens");
    (dir, markers)
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("listed")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn e3b_28_a_marker_is_never_torn_by_a_crash_mid_write() {
    let (dir, markers) = marker_dir();
    let path = dir.path().join("markers");
    let old = marker_for("slot0", did(2), 3);
    let new = marker_for("slot0", did(3), 9);
    markers.write(&old).expect("written");
    let old_bytes = fs::read(path.join("slot0")).expect("marker");
    assert_eq!(
        names_in(&path),
        ["reports", "slot0"],
        "no temporary file is left by a write"
    );

    // A crash before the rename leaves the old marker, whole.
    for (at, stage) in [
        WriteStage::Created,
        WriteStage::HalfWritten,
        WriteStage::Synced,
    ]
    .into_iter()
    .enumerate()
    {
        let crashed = markers.write_observed(&new, &mut |reached| {
            if reached == stage {
                Err(std::io::Error::other("the process died here"))
            } else {
                Ok(())
            }
        });
        assert!(crashed.is_err(), "{stage:?}: the write did not finish");
        assert_eq!(
            markers.read("slot0", &node()),
            MarkerRead::Present(old.clone()),
            "{stage:?}: the old marker is read"
        );
        assert_eq!(
            fs::read(path.join("slot0")).expect("marker"),
            old_bytes,
            "{stage:?}: byte for byte"
        );
        let left: Vec<String> = names_in(&path)
            .into_iter()
            .filter(|name| name.starts_with(".tmp-slot0-"))
            .collect();
        assert_eq!(
            left.len(),
            at + 1,
            "{stage:?}: the crash left its temporary file: {left:?}"
        );
    }
    let half = names_in(&path)
        .into_iter()
        .filter(|name| name.starts_with(".tmp-"))
        .map(|name| fs::read(path.join(name)).expect("temporary"))
        .find(|bytes| !bytes.is_empty() && bytes.len() < old_bytes.len());
    assert!(
        half.is_some_and(|bytes| serde_json::from_slice::<Marker>(&bytes).is_err()),
        "the half-written bytes exist only under a temporary name"
    );

    // A crash after the rename leaves the new marker, whole.
    let crashed = markers.write_observed(&new, &mut |reached| {
        if reached == WriteStage::Renamed {
            Err(std::io::Error::other("the process died here"))
        } else {
            Ok(())
        }
    });
    assert!(crashed.is_err(), "the directory was not synchronised");
    assert_eq!(
        markers.read("slot0", &node()),
        MarkerRead::Present(new.clone()),
        "the new marker is read"
    );

    // The next start removes the temporaries and nothing else.
    fs::write(path.join("slot1"), b"{").expect("another slot's damaged marker");
    markers.clear_scratch().expect("cleared");
    assert_eq!(
        names_in(&path),
        ["reports", "slot0", "slot1"],
        "temporaries removed; markers, even damaged ones, kept"
    );
    assert_eq!(
        markers.read("slot0", &node()),
        MarkerRead::Present(new),
        "kept"
    );

    // A write that cannot happen leaves nothing behind.
    let mut too_long = marker_for("slot1", did(2), 3);
    too_long.fsid = Some("f".repeat(5000));
    assert!(markers.write(&too_long).is_err(), "over 4096 bytes");
    let mut bad_name = marker_for("slot1", did(2), 3);
    "../slot1".clone_into(&mut bad_name.slot);
    assert!(markers.write(&bad_name).is_err(), "not a slot name");
    assert_eq!(
        names_in(&path),
        ["reports", "slot0", "slot1"],
        "nothing new"
    );
    assert_eq!(
        names_in(dir.path()),
        ["markers"],
        "and nothing outside the directory"
    );

    // Delete is idempotent and refuses other names.
    markers.delete("slot0").expect("deleted");
    markers.delete("slot0").expect("already gone");
    assert_eq!(markers.read("slot0", &node()), MarkerRead::Absent, "gone");
    assert!(
        markers.delete("reports").is_err(),
        "only a slot's marker is deleted"
    );
    assert!(
        path.join("reports").is_dir(),
        "the reports directory is untouched"
    );
}

#[test]
fn e3b_28_a_marker_that_is_not_coherent_is_unreadable_never_absent() {
    let (dir, markers) = marker_dir();
    let path = dir.path().join("markers").join("slot0");
    let good = marker_for("slot0", did(2), 3);
    let plant = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut value = serde_json::to_value(&good).expect("serialises");
        change(&mut value);
        fs::write(&path, serde_json::to_vec(&value).expect("serialises")).expect("plant");
        markers.read("slot0", &node())
    };

    assert_eq!(
        markers.read("slot0", &node()),
        MarkerRead::Absent,
        "nothing there"
    );
    assert_eq!(
        plant(&|_| {}),
        MarkerRead::Present(good.clone()),
        "the marker as written"
    );
    assert_eq!(
        markers.read("slot0", &did(4)),
        MarkerRead::OtherNode,
        "read by another node's runner"
    );
    let unreadable: [JsonChange<'_>; 9] = [
        ("another version", &|v| v["version"] = 2.into()),
        ("another slot's marker", &|v| v["slot"] = "slot1".into()),
        ("an owner without a generation", &|v| {
            v["generation"] = serde_json::Value::Null;
        }),
        ("a generation without an owner", &|v| {
            v["owner"] = serde_json::Value::Null;
        }),
        ("nobody named and no wipe begun", &|v| {
            v["owner"] = serde_json::Value::Null;
            v["generation"] = serde_json::Value::Null;
        }),
        ("an owner written as a DID", &|v| {
            v["owner"] = did(2).to_string().into();
        }),
        ("an unknown member", &|v| v["mode"] = "write".into()),
        ("a missing member", &|v| {
            v.as_object_mut().expect("object").remove("total_bytes");
        }),
        ("a negative size", &|v| v["usable_bytes"] = (-1).into()),
    ];
    for (what, change) in unreadable {
        assert_eq!(plant(change), MarkerRead::Unreadable, "{what}");
    }
    let wipe_only = plant(&|v| {
        v["owner"] = serde_json::Value::Null;
        v["generation"] = serde_json::Value::Null;
        v["wipe_begun_at"] = 5.into();
    });
    assert_eq!(
        wipe_only.marker().map(Marker::identity),
        Some(None),
        "a wipe-only marker is a marker that names nobody"
    );
    assert_eq!(
        wipe_only.marker().and_then(Marker::recorded),
        None,
        "and records no reservation"
    );
    let without_fsid = plant(&|v| {
        v.as_object_mut().expect("object").remove("fsid");
    });
    assert_eq!(
        without_fsid
            .marker()
            .and_then(Marker::recorded)
            .map(|r| r.fsid),
        Some(None),
        "a marker without an identity compares the size alone"
    );
    for name in ["../slot0", "reports", "slot0/x", ""] {
        assert_eq!(
            markers.read(name, &node()),
            MarkerRead::Unreadable,
            "{name:?} is not a slot and is never opened"
        );
    }
}

#[test]
fn e3b_28_a_report_file_is_made_fresh_read_once_and_never_followed() {
    let (dir, markers) = marker_dir();
    let reports = dir.path().join("markers/reports");
    let file = reports.join("slot0.json");
    let mode = fs::metadata(&reports)
        .expect("reports")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(
        mode & 0o077,
        0,
        "the reports directory is the runner's alone: {mode:o}"
    );

    markers.prepare_report("slot0").expect("prepared");
    let meta = fs::metadata(&file).expect("the report file");
    assert_eq!(meta.len(), 0, "empty");
    assert_eq!(
        meta.permissions().mode() & 0o7777,
        0o666,
        "writable by the job user, whatever the umask"
    );
    assert!(
        matches!(
            markers.take_report("slot0"),
            Err(ReportReadError::Invalid(ReportError::Empty))
        ),
        "a container that wrote nothing left no report"
    );
    assert!(!file.exists(), "the file is removed once read");
    assert!(
        matches!(markers.take_report("slot0"), Err(ReportReadError::Io(_))),
        "and cannot be read twice"
    );

    let emptied = Report::Wipe(WipeReport::emptied(12));
    markers.prepare_report("slot0").expect("prepared");
    fs::write(&file, emptied.to_json()).expect("the container writes");
    assert_eq!(
        markers.take_report("slot0").expect("read"),
        emptied,
        "the report"
    );

    // A new run never reads an old run's report.
    fs::write(&file, emptied.to_json()).expect("an old report");
    markers.prepare_report("slot0").expect("prepared");
    assert_eq!(
        fs::metadata(&file).expect("file").len(),
        0,
        "replaced by an empty file"
    );
    markers.take_report("slot0").expect_err("empty");

    // Too long: never read whole.
    fs::write(&file, vec![b' '; REPORT_MAX_BYTES + 10]).expect("a long file");
    assert!(
        matches!(
            markers.take_report("slot0"),
            Err(ReportReadError::Invalid(ReportError::TooLong))
        ),
        "over 64 KiB"
    );

    // A link at the report's name is removed, not followed.
    let target = dir.path().join("target.json");
    fs::write(&target, emptied.to_json()).expect("a report outside");
    std::os::unix::fs::symlink(&target, &file).expect("link");
    assert!(
        matches!(markers.take_report("slot0"), Err(ReportReadError::Io(_))),
        "the link is not followed, even to a report that says emptied"
    );
    assert!(fs::symlink_metadata(&file).is_err(), "the link is gone");
    assert_eq!(
        fs::read(&target).expect("target"),
        emptied.to_json(),
        "its target is intact"
    );
    std::os::unix::fs::symlink(&target, &file).expect("link");
    markers
        .prepare_report("slot0")
        .expect("prepared over a link");
    assert!(
        fs::symlink_metadata(&file)
            .expect("file")
            .file_type()
            .is_file(),
        "a fresh regular file replaced the link"
    );
    assert_eq!(
        fs::read(&target).expect("target"),
        emptied.to_json(),
        "the target was not written"
    );

    for name in ["../slot0", "slot0.json", "reports", ""] {
        assert!(
            markers.prepare_report(name).is_err(),
            "{name:?} is not a slot"
        );
        assert!(markers.take_report(name).is_err(), "{name:?} is not a slot");
    }
}

#[test]
fn e3b_28_the_real_probe_and_check_slot_agree_about_one_filesystem() {
    // The runner's view (the probe) and the daemon's view (the report a
    // check container writes) of one directory must compare equal, or no
    // slot could ever be reserved: both sides must write the size and the
    // filesystem's identity the same way.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let slot = dir.path().join("slot0");
    fs::create_dir(&slot).expect("slot");
    let report = dir.path().join("report.json");
    fs::write(&report, b"").expect("the report file, as the runner makes it");
    let code = crate::wipe::check_main(&crate::wipe::SlotArgs {
        workspace_dir: slot,
        report: report.clone(),
        member: crate::wipe::MemberDirArgs::default(),
    });
    assert_eq!(
        format!("{code:?}"),
        format!("{:?}", std::process::ExitCode::SUCCESS),
        "check-slot wrote a report"
    );
    let Report::Check(seen) = Report::parse(&fs::read(&report).expect("report")).expect("a report")
    else {
        panic!("check-slot writes a check report");
    };
    let facts = crate::slots::FsSlotProbe::open(dir.path())
        .expect("the root opens")
        .inspect("slot0")
        .expect("examined");
    assert_eq!(seen.entries, Some(0), "an empty directory");
    assert_eq!(seen.total_bytes, facts.total_bytes, "the same size");
    assert!(facts.fsid.is_some(), "the probe gives an identity");
    assert_eq!(
        seen.fsid, facts.fsid,
        "the same identity, written the same way"
    );
    assert_eq!(seen.root_uid, facts.root_uid, "the same owner");
    assert_eq!(
        seen.f_type == EXT4_MAGIC,
        facts.ext4,
        "the same answer about ext4"
    );
    // The comparison itself: everything but the type agrees here, and the
    // type is the temporary directory's, so make the report say ext4 as a
    // slot's would.
    let as_ext4 = CheckReport {
        f_type: EXT4_MAGIC,
        ..seen
    };
    assert!(daemon_view_agrees(&facts, &as_ext4), "the two views agree");
}

// ---------------------------------------------------------------------
// E3b.28: start
// ---------------------------------------------------------------------

#[tokio::test]
async fn e3b_28_the_runner_refuses_to_start_on_a_workspace_root_it_cannot_trust() {
    let site = Site::new();
    let root = site.root();
    let markers = root.join("markers");
    let open = || {
        SlotStore::open(
            site.config(),
            Box::new(FakeSlotProbe::new(site.facts_dir())),
            wipe_image(),
        )
        .map(|_| ())
    };
    let restore_markers = || {
        let _ = fs::remove_file(&markers);
        let _ = fs::create_dir(&markers);
        fs::set_permissions(&markers, fs::Permissions::from_mode(0o700)).expect("mode");
    };

    // What a stopped runner left behind is cleared; markers are kept.
    fs::create_dir(markers.join("reports")).expect("reports");
    fs::write(markers.join(".tmp-slot0-0123456789abcdef"), b"{").expect("a temporary");
    fs::write(markers.join("reports/slot0.json"), b"{}").expect("a stale report");
    fs::write(markers.join("reports/notes.txt"), b"kept").expect("another file");
    site.plant_marker(&marker_for("slot0", did(2), 3));
    assert_eq!(open(), Ok(()), "a sound root");
    assert_eq!(
        names_in(&markers),
        ["reports", "slot0"],
        "the temporary is gone, the marker kept"
    );
    assert_eq!(
        names_in(&markers.join("reports")),
        ["notes.txt"],
        "stale reports are gone"
    );
    fs::remove_file(markers.join("reports/notes.txt")).expect("remove");
    fs::remove_dir(markers.join("reports")).expect("remove");
    fs::remove_file(markers.join("slot0")).expect("remove");
    assert_eq!(open(), Ok(()), "reports/ is made when missing");
    let mode = fs::metadata(markers.join("reports"))
        .expect("reports")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "with mode 0700");

    // An unmounted slot is a problem to report, not a reason to stop.
    site.edit_facts("slot0", |facts| facts.mount_point = false);
    assert_eq!(open(), Ok(()), "an unmounted slot still starts");

    // markers/ must be a real directory of the runner's, mode 0700.
    fs::set_permissions(&markers, fs::Permissions::from_mode(0o750)).expect("mode");
    assert_eq!(
        open(),
        Err(SlotsStartError::Markers("its mode is not 0700")),
        "group-readable"
    );
    fs::set_permissions(&markers, fs::Permissions::from_mode(0o700)).expect("mode");
    fs::remove_dir_all(&markers).expect("remove");
    assert_eq!(
        open(),
        Err(SlotsStartError::Markers("it is missing")),
        "missing"
    );
    let elsewhere = site.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).expect("a directory outside the root");
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).expect("mode");
    std::os::unix::fs::symlink(&elsewhere, &markers).expect("link");
    assert_eq!(
        open(),
        Err(SlotsStartError::Markers("it is not a directory")),
        "a link to a directory is not followed"
    );
    assert_eq!(
        names_in(&elsewhere),
        Vec::<String>::new(),
        "nothing was made through the link"
    );
    restore_markers();
    fs::remove_file(&markers).ok();
    fs::remove_dir(&markers).expect("remove");
    fs::write(&markers, b"").expect("a file");
    assert_eq!(
        open(),
        Err(SlotsStartError::Markers("it is not a directory")),
        "a file"
    );
    restore_markers();

    // Every configured slot must be a directory, not a link.
    fs::remove_dir(root.join("slot1")).expect("remove");
    assert_eq!(
        open(),
        Err(SlotsStartError::SlotNotDirectory("slot1".to_owned())),
        "a missing slot"
    );
    std::os::unix::fs::symlink(root.join("slot0"), root.join("slot1")).expect("link");
    assert_eq!(
        open(),
        Err(SlotsStartError::SlotNotDirectory("slot1".to_owned())),
        "a slot that is a link to another slot"
    );
    fs::remove_file(root.join("slot1")).expect("remove");
    fs::write(root.join("slot1"), b"").expect("a file");
    assert_eq!(
        open(),
        Err(SlotsStartError::SlotNotDirectory("slot1".to_owned())),
        "a file"
    );
    fs::remove_file(root.join("slot1")).expect("remove");
    fs::create_dir(root.join("slot1")).expect("slot");
    assert_eq!(open(), Ok(()), "put right");

    // The root itself.
    let moved = site.dir.path().join("moved");
    fs::rename(&root, &moved).expect("move the root away");
    assert_eq!(
        open(),
        Err(SlotsStartError::RootNotDirectory),
        "a missing root"
    );
    std::os::unix::fs::symlink(&moved, &root).expect("link");
    assert_eq!(
        open(),
        Err(SlotsStartError::RootNotDirectory),
        "a link is not followed"
    );
    fs::remove_file(&root).expect("remove");
    fs::rename(&moved, &root).expect("move it back");

    // The wipe image must be on the daemon and declare no volume.
    let start = |image: ImageId| {
        let store = SlotStore::open(
            site.config(),
            Box::new(FakeSlotProbe::new(site.facts_dir())),
            image,
        )
        .expect("the root is sound");
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let backend = site.backend.clone();
        async move {
            let cgroup = FakeCgroup::new(&backend);
            Runner::start_with_slots(config, backend, cgroup, store)
                .await
                .map(|_| ())
        }
    };
    assert_eq!(
        start(image(7)).await,
        Err(StartError::Slots(SlotsStartError::WipeImageAbsent)),
        "an image the daemon does not have"
    );
    assert_eq!(
        start(image(2)).await,
        Err(StartError::Slots(SlotsStartError::WipeImageHasVolumes)),
        "an image that declares a volume"
    );
    assert_eq!(start(wipe_image()).await, Ok(()), "the wipe image");
    site.backend.go_down();
    assert_eq!(
        start(wipe_image()).await,
        Err(StartError::DaemonUnavailable),
        "no daemon, no start"
    );
}

#[tokio::test]
async fn e3b_28_the_runner_finds_its_own_image_by_hostname_and_label() {
    let backend = daemon();
    backend.add_image(&wipe_image(), &[]);
    // The runner's own container, as Compose makes it: it carries
    // `org.stratum.runner` with the node's DID.
    let mut own = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
    own.name = "tenant-runner-1".to_owned();
    own.image = wipe_image();
    own.labels = std::collections::BTreeMap::from([(LABEL_RUNNER.to_owned(), node().to_string())]);
    let id = backend.adopt(own.clone(), ContainerState::Running);
    let hostname = format!("{}\n", &id.as_str()[..12]);

    assert_eq!(
        own_image(&backend, &node(), &hostname).await,
        Ok(wipe_image()),
        "the image of the container whose ID the hostname starts"
    );
    assert_eq!(
        own_image(&backend, &node(), id.as_str()).await,
        Ok(wipe_image()),
        "the full ID works too"
    );

    let refused = |result: Result<ImageId, SlotsStartError>| {
        assert!(
            matches!(result, Err(SlotsStartError::OwnImage(_))),
            "refused: {result:?}"
        );
    };
    // The label must name this node.
    refused(own_image(&backend, &did(4), &hostname).await);
    // A hostname that is not a container ID never reaches the daemon.
    let inspects = backend.calls().len();
    for name in [
        "runner",
        "tenant-runner-1",
        "",
        "0123456789a",
        "../etc/passwd",
        "0123456789AB",
    ] {
        refused(own_image(&backend, &node(), name).await);
    }
    assert_eq!(backend.calls().len(), inspects, "no inspect was sent");
    // No such container.
    refused(own_image(&backend, &node(), "ffffffffffff").await);

    // A container without the label is not the runner, whatever it runs.
    let other = daemon();
    other.add_image(&wipe_image(), &[]);
    let mut unlabelled = own.clone();
    unlabelled.labels.clear();
    let id = other.adopt(unlabelled, ContainerState::Running);
    refused(own_image(&other, &node(), &id.as_str()[..12]).await);
    // An ambiguous prefix is nobody.
    other.adopt(own, ContainerState::Running);
    refused(own_image(&other, &node(), "000000000000").await);

    backend.go_down();
    refused(own_image(&backend, &node(), &hostname).await);
}

// ---------------------------------------------------------------------
// E3b.29: wipe
// ---------------------------------------------------------------------

#[tokio::test]
async fn e3b_29_wipe_is_refused_while_any_container_of_the_owner_exists_even_exited() {
    for state in [
        ContainerState::Running,
        ContainerState::Exited,
        ContainerState::Created,
    ] {
        let site = Site::new();
        let runner = site.runner().await;
        site.plant_marker(&marker_for("slot0", did(2), 3));
        let before = site.marker_bytes("slot0");
        // A job of the owner that does not even mount the slot.
        let name = site.job(did(2), lease(1), state);

        let refused = runner
            .wipe("slot0", &expect(did(2), 3))
            .await
            .expect_err("refused");
        assert_refused(&refused.refusal, 409, "workspace_in_use", None);
        assert!(refused.blocked.is_empty(), "no entries named");
        assert_eq!(site.creates(), 0, "{state:?}: no wipe container was made");
        assert_eq!(
            site.marker_bytes("slot0"),
            before,
            "{state:?}: the marker records no wipe"
        );
        assert_eq!(
            site.backend.state_of(&name),
            Some(state),
            "{state:?}: the wipe did not touch the owner's container"
        );
        // The administrator's quarantine option does not waive it.
        let refused = runner
            .wipe("slot0", &QUARANTINED)
            .await
            .expect_err("refused");
        assert_refused(&refused.refusal, 409, "workspace_in_use", None);

        // Another owner's job, and another node's job of this owner, do
        // not count. Once the owner's container is gone the wipe runs.
        site.job(did(3), lease(2), ContainerState::Running);
        let foreign = build_spec(&did(4), BRIDGE, &request(did(2), lease(3)));
        site.backend.adopt(foreign, ContainerState::Running);
        if state == ContainerState::Running {
            runner.stop(&lease(1)).await.expect("stopped");
        }
        runner.remove(&lease(1)).await.expect("removed");
        let wiped = runner
            .wipe("slot0", &expect(did(2), 3))
            .await
            .expect("wiped");
        assert_eq!(
            wiped,
            Wiped {
                slot: "slot0".to_owned(),
                entries_removed: 5
            },
            "{state:?}: the wipe ran"
        );
    }

    // The expected owner counts too, when the marker is already gone.
    let site = Site::new();
    let runner = site.runner().await;
    site.job(did(2), lease(1), ContainerState::Exited);
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 409, "workspace_in_use", None);
    assert_eq!(
        site.marker_bytes("slot0"),
        None,
        "no wipe-only marker was written"
    );
    assert_eq!(site.creates(), 0, "no container was made");
}

#[tokio::test]
async fn e3b_29_wipe_is_refused_while_a_container_mounts_the_slot() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let before = site.marker_bytes("slot0");
    let job_of_another = |lease: LeaseId, change: &dyn Fn(&mut ContainerSpec)| {
        let mut spec = build_spec(&node(), BRIDGE, &request(did(3), lease));
        change(&mut spec);
        let name = spec.name.clone();
        let id = site.backend.adopt(spec, ContainerState::Exited);
        (name, id)
    };
    let source = site.source("slot0");

    let mounting: [SpecChange<'_>; 3] = [
        ("mounted and labelled, as a job is", &|spec| {
            mount_workspace(spec, "slot0", &source, WorkspaceMode::Read);
        }),
        ("mounted without the label", &|spec| {
            mount_workspace(spec, "slot0", &source, WorkspaceMode::Write);
            spec.labels.remove(LABEL_SLOT);
        }),
        ("labelled without the mount", &|spec| {
            spec.labels
                .insert(LABEL_SLOT.to_owned(), "slot0".to_owned());
        }),
    ];
    for (what, change) in mounting {
        let (_, id) = job_of_another(lease(1), change);
        for request in [expect(did(2), 3), QUARANTINED] {
            let refused = runner.wipe("slot0", &request).await.expect_err("refused");
            assert_refused(&refused.refusal, 409, "workspace_in_use", None);
        }
        assert_eq!(
            site.marker_bytes("slot0"),
            before,
            "{what}: the marker records no wipe"
        );
        assert_eq!(site.creates(), 0, "{what}: no wipe container was made");
        crate::backend::RuntimeBackend::remove(&site.backend, &id)
            .await
            .expect("removed");
    }

    // A container on another slot is not in the way.
    let other = site.source("slot1");
    job_of_another(lease(2), &|spec| {
        mount_workspace(spec, "slot1", &other, WorkspaceMode::Write);
    });
    runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("wiped");
    // But it is for its own slot, whatever the marker says.
    let refused = runner
        .wipe("slot1", &QUARANTINED)
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 409, "workspace_in_use", None);
}

#[tokio::test]
async fn e3b_29_the_wipe_container_runs_as_65532_with_only_the_slot_and_report_mounted() {
    let site = Site::new();
    let runner = site.runner().await;
    runner
        .reserve("slot1", &reserve_for(did(2), 3))
        .await
        .expect("reserved");
    // A job of another owner is running, so the list below is not empty.
    site.job(did(3), lease(1), ContainerState::Running);
    site.set_wipe(Act::Hang);
    let refused = runner
        .wipe("slot1", &expect(did(2), 3))
        .await
        .expect_err("the wait ran out");
    assert_eq!(refused.refusal.code, "wipe_running", "{refused:?}");

    let specs = site.backend.created_specs();
    assert_eq!(specs.len(), 2, "one check container and one wipe container");
    for (spec, role, command) in [
        (&specs[0], SlotRole::Check, "check-slot"),
        (&specs[1], SlotRole::Wipe, "wipe-slot"),
    ] {
        assert_eq!(
            spec.name,
            slot_container_name(&node(), role, "slot1"),
            "the fixed name"
        );
        assert_eq!(spec.image, wipe_image(), "the runner's own image");
        assert_eq!(
            spec.cmd,
            [command],
            "the runner's subcommand, with its default paths"
        );
        assert_eq!(spec.user, JOB_USER, "the job user, 65532:65532");
        assert!(spec.readonly_rootfs, "read-only root");
        assert_eq!(spec.cap_drop, ["ALL"], "every capability dropped");
        assert_eq!(
            spec.security_opt,
            ["no-new-privileges"],
            "no new privileges"
        );
        assert_eq!(spec.network_mode, "none", "no network");
        assert_eq!(spec.ipc_mode, "private", "private IPC");
        assert_eq!(spec.pid_mode, "", "a private PID namespace");
        assert_eq!(spec.cgroupns_mode, "private", "private cgroup namespace");
        assert_eq!(spec.log_driver, "none", "logging off");
        assert_eq!(spec.restart_policy, "no", "never restarted");
        assert!(spec.tmpfs.is_empty(), "no tmpfs");
        assert!(spec.env.names().is_empty(), "no environment");
        assert_eq!(spec.memory, 256 * 1024 * 1024, "256 MiB");
        assert_eq!(spec.memory_swap, spec.memory, "no swap");
        assert_eq!(spec.pids_limit, 64, "64 processes");
        assert_eq!(spec.nano_cpus, 1_000_000_000, "one CPU");

        assert_eq!(
            spec.mounts.len(),
            2,
            "two mounts and no more: {:?}",
            spec.mounts
        );
        assert_eq!(spec.mounts[0].source, site.source("slot1"), "that slot");
        assert_eq!(spec.mounts[0].target, "/workspace", "at /workspace");
        // L5: the check only reads, so its slot mount cannot write.
        assert_eq!(
            spec.mounts[0].read_only,
            role == SlotRole::Check,
            "the slot is read-only for the check and read-write for the wipe"
        );
        assert_eq!(
            spec.mounts[1].source,
            format!("{}/markers/reports/slot1.json", site.root().display()),
            "its own report file"
        );
        assert_eq!(
            spec.mounts[1].target, "/run/stratum-wipe/report.json",
            "the report"
        );
        assert!(!spec.mounts[1].read_only, "the report is written by both");
        assert!(
            !spec
                .mounts
                .iter()
                .any(|mount| mount.source.ends_with("slot0")
                    || mount.source.ends_with("markers")
                    || mount.source.ends_with("reports")
                    || mount.source.starts_with(BRIDGE)),
            "no other slot, no markers directory, no lease directory"
        );

        let labels: Vec<(&str, &str)> = spec
            .labels
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let node_did = node().to_string();
        assert_eq!(
            labels,
            [
                (LABEL_NODE, node_did.as_str()),
                (LABEL_PROFILE, "wipe/1"),
                (LABEL_ROLE, role.as_str()),
                (LABEL_SLOT, "slot1"),
            ],
            "node, profile, role and slot; no owner, generation, installation or lease"
        );

        // The profile a correct daemon reports for it.
        let profile = expected(spec);
        assert_eq!(profile.version, "wipe/1", "versioned apart from a job");
        assert!(!profile.privileged, "not privileged");
        assert!(
            profile.devices.is_empty() && profile.cap_add.is_empty(),
            "nothing added"
        );
        assert!(profile.binds.is_empty(), "HostConfig.Binds is never used");
    }

    // The report file each container was given: fresh, empty, writable by
    // the job user.
    for started in site.started() {
        assert_eq!(started.slot, "slot1", "{started:?}");
        assert_eq!(started.report_len, 0, "an empty report file: {started:?}");
        assert_eq!(
            started.report_mode, 0o666,
            "writable by the job user: {started:?}"
        );
    }

    // The wipe container is running. It is the runner's own work on a
    // slot: no list shows it, no owner stop reaches it, and it is not a
    // malformed job.
    let wipe = slot_container_name(&node(), SlotRole::Wipe, "slot1");
    assert_eq!(
        site.backend.state_of(&wipe),
        Some(ContainerState::Running),
        "running"
    );
    let listed = runner.list(None).await.expect("listed");
    assert_eq!(listed.containers.len(), 1, "only the job: {listed:?}");
    assert_eq!(listed.containers[0].owner, did(3), "the other owner's job");
    for owner in [did(2), did(3)] {
        runner.stop_owner(&owner).await.expect("stopped");
    }
    assert_eq!(
        site.backend.state_of(&wipe),
        Some(ContainerState::Running),
        "an owner stop never ends a wipe"
    );
    assert!(
        runner
            .list(Some(&did(2)))
            .await
            .expect("listed")
            .containers
            .is_empty(),
        "nor is it listed for the slot's owner"
    );
    assert!(
        !logs().contains(&wipe),
        "the wipe container is not reported as a container with malformed labels"
    );
}

#[tokio::test]
async fn e3b_29_the_marker_records_the_wipe_before_anything_is_deleted() {
    let site = Site::new();
    let runner = site.runner().await;
    runner
        .reserve("slot0", &reserve_for(did(2), 1))
        .await
        .expect("reserved");
    let reserved = site.marker("slot0").expect("marker");

    // The wipe container starts and never finishes.
    site.set_wipe(Act::Hang);
    let refused = runner
        .wipe("slot0", &expect(did(2), 1))
        .await
        .expect_err("the wait ran out");
    assert_refused(&refused.refusal, 409, "wipe_running", None);

    // What the container saw when it started: the wipe already recorded.
    let at_start = site.started().pop().expect("the wipe started");
    assert_eq!(at_start.command, "wipe-slot", "the wipe");
    let seen: Marker =
        serde_json::from_slice(&at_start.marker.expect("a marker at the start")).expect("a marker");
    assert!(
        seen.wipe_begun_at.is_some(),
        "recorded before the container started"
    );
    assert_eq!(
        seen.identity(),
        reserved.identity(),
        "the owner is still named"
    );
    assert_eq!(
        Marker {
            wipe_begun_at: None,
            ..seen.clone()
        },
        reserved,
        "nothing else in the marker changed"
    );
    assert_eq!(
        site.marker("slot0"),
        Some(seen.clone()),
        "and it stays while the wipe runs"
    );

    // A slot whose wipe has not finished is never mounted or reserved,
    // for its owner or anyone.
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "marker");
    for owner in [did(2), did(3)] {
        let refusal = runner
            .reserve("slot0", &reserve_for(owner, 1))
            .await
            .expect_err("refused");
        assert_mismatch(&refusal, "marker");
    }

    // The same request again waits for the running container, then wipes
    // again; the time of the first beginning is kept.
    site.set_wipe(Act::emptied(7));
    let wipe = slot_container_name(&node(), SlotRole::Wipe, "slot0");
    let killer = {
        let backend = site.backend.clone();
        let wipe = wipe.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert!(
                backend.exit(&wipe, 137),
                "the first wipe container is killed"
            );
        })
    };
    let wiped = runner
        .wipe("slot0", &expect(did(2), 1))
        .await
        .expect("the second call finishes the wipe");
    killer.await.expect("joined");
    assert_eq!(
        wiped.entries_removed, 7,
        "the entries the finishing run removed"
    );
    let runs: Vec<Started> = site
        .started()
        .into_iter()
        .filter(|started| started.command == "wipe-slot")
        .collect();
    assert_eq!(runs.len(), 2, "the killed run and the one that finished");
    assert_eq!(
        runs[1]
            .marker
            .as_deref()
            .map(serde_json::from_slice::<Marker>)
            .map(Result::ok),
        Some(Some(seen)),
        "the second run found the first run's marker, unchanged"
    );
    assert_eq!(
        site.marker_bytes("slot0"),
        None,
        "the marker is deleted once emptied"
    );
    assert_eq!(
        site.backend.container_count(),
        0,
        "both wipe containers are gone"
    );
    assert!(
        !runner.info().await.expect("info").slots[0].wiping,
        "the slot is no longer wiping"
    );

    // A wipe of a slot with no marker writes a wipe-only marker first.
    let wiped = runner.wipe("slot1", &QUARANTINED).await.expect("wiped");
    assert_eq!(wiped.slot, "slot1", "the slot");
    let at_start = site.started().pop().expect("the wipe started");
    let seen: Marker =
        serde_json::from_slice(&at_start.marker.expect("a marker at the start")).expect("a marker");
    assert_eq!(seen.identity(), None, "it names nobody");
    assert!(seen.wipe_begun_at.is_some(), "and records the wipe");
    assert_eq!(seen.node, node(), "this node's");
    assert_eq!(site.marker_bytes("slot1"), None, "deleted once emptied");

    // A wipe replaces a marker it cannot read, when told the slot is
    // quarantined, and never before the checks pass.
    fs::write(site.marker_path("slot1"), b"damaged").expect("plant");
    let refused = runner
        .wipe("slot1", &expect(did(2), 1))
        .await
        .expect_err("refused");
    assert_mismatch(&refused.refusal, "marker_unreadable");
    assert_eq!(
        site.marker_bytes("slot1").as_deref(),
        Some(b"damaged".as_slice()),
        "a refused wipe changes nothing"
    );
    site.set_wipe(Act::Exit {
        code: 137,
        report: None,
    });
    let refused = runner
        .wipe("slot1", &QUARANTINED)
        .await
        .expect_err("killed");
    assert_refused(&refused.refusal, 500, "wipe_failed", None);
    assert_eq!(
        site.marker("slot1")
            .map(|marker| (marker.identity(), marker.wipe_begun_at.is_some())),
        Some((None, true)),
        "the damaged marker was replaced by a wipe-only one before the container ran"
    );
}

#[tokio::test]
async fn e3b_29_a_blocked_wipe_keeps_the_marker_and_names_the_entry() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let entry = BlockedEntry {
        path: "e3b29-canary-dir/inner".to_owned(),
        reason: "mount_point".to_owned(),
    };
    site.set_wipe(Act::report(&Report::Wipe(WipeReport::blocked(
        17,
        entry.clone(),
    ))));

    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("blocked");
    assert_refused(&refused.refusal, 409, "workspace_wipe_incomplete", None);
    assert_eq!(refused.blocked, [entry], "the entry the wipe stopped at");
    let kept = site.marker("slot0").expect("the marker is kept");
    assert_eq!(
        kept.identity(),
        Some(SlotMarker {
            owner: did(2),
            generation: 3
        }),
        "still the owner's"
    );
    let begun = kept.wipe_begun_at.expect("and records the wipe");
    assert_eq!(
        site.backend.container_count(),
        0,
        "the wipe container was removed"
    );
    assert!(
        !logs().contains("e3b29-canary-dir"),
        "a tenant's file name is never logged"
    );

    // Anything that is not a valid wipe report from a container that
    // exited 0 is a failed wipe: the marker stays, the slot is not free.
    let emptied = Report::Wipe(WipeReport::emptied(3)).to_json();
    let contradictory =
        br#"{"mode":"wipe","version":1,"outcome":"emptied","entries_removed":1,"blocked":[{"path":"a","reason":"changed"}]}"#;
    for (act, what) in [
        (
            Act::Exit {
                code: 2,
                report: None,
            },
            "exit 2 and no report",
        ),
        (
            Act::Exit {
                code: 0,
                report: None,
            },
            "exit 0 and an empty file",
        ),
        (
            Act::Exit {
                code: 137,
                report: None,
            },
            "killed",
        ),
        (
            Act::Exit {
                code: 137,
                report: Some(emptied.clone()),
            },
            "killed, with a file that says emptied",
        ),
        (
            Act::Exit {
                code: 1,
                report: Some(emptied.clone()),
            },
            "exit 1, with a file that says emptied",
        ),
        (
            Act::Exit {
                code: 0,
                report: Some(emptied[..emptied.len() - 1].to_vec()),
            },
            "a torn report",
        ),
        (
            Act::Exit {
                code: 0,
                report: Some(contradictory.to_vec()),
            },
            "a report that contradicts itself",
        ),
        (Act::check(Some(0)), "a check's report"),
        (
            Act::Exit {
                code: 0,
                report: Some(vec![b' '; REPORT_MAX_BYTES + 1]),
            },
            "a report over 64 KiB",
        ),
    ] {
        site.set_wipe(act);
        let refused = runner
            .wipe("slot0", &expect(did(2), 3))
            .await
            .expect_err("failed");
        assert_refused(&refused.refusal, 500, "wipe_failed", None);
        assert!(refused.blocked.is_empty(), "{what}: nothing named");
        let marker = site.marker("slot0").expect("the marker is kept");
        assert_eq!(
            marker.wipe_begun_at,
            Some(begun),
            "{what}: the wipe's beginning is recorded once"
        );
        assert_eq!(
            site.backend.container_count(),
            0,
            "{what}: the container was removed"
        );
    }

    // The rerun that empties the slot ends it.
    site.set_wipe(Act::emptied(2));
    let wiped = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("wiped");
    assert_eq!(wiped.entries_removed, 2, "what the last run removed");
    assert_eq!(site.marker_bytes("slot0"), None, "the marker is gone");
    // And a repeat of the finished wipe wipes an empty slot again.
    site.set_wipe(Act::emptied(0));
    let again = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("an absent marker is accepted");
    assert_eq!(again.entries_removed, 0, "nothing left to remove");
    assert_eq!(site.marker_bytes("slot0"), None, "still no marker");
}

#[tokio::test]
async fn e3b_29_a_wipe_aimed_at_another_owners_marker_is_refused() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let before = site.marker_bytes("slot0");

    let none = WipeRequest {
        expect: None,
        quarantined: false,
    };
    for (request, what) in [
        (expect(did(3), 3), "another owner"),
        (expect(did(2), 2), "the owner's earlier generation"),
        (expect(did(2), 4), "the owner's later generation"),
        (none, "nobody expected"),
    ] {
        let refused = runner.wipe("slot0", &request).await.expect_err("refused");
        assert_mismatch(&refused.refusal, "marker");
        assert_eq!(
            site.marker_bytes("slot0"),
            before,
            "{what}: the marker is untouched"
        );
        assert_eq!(site.creates(), 0, "{what}: no wipe container was made");
    }
    let mut foreign = marker_for("slot1", did(2), 3);
    foreign.node = did(4);
    site.plant_marker(&foreign);
    let refused = runner
        .wipe("slot1", &expect(did(2), 3))
        .await
        .expect_err("refused");
    assert_mismatch(&refused.refusal, "marker_other_node");

    // A wipe never runs on a slot that is not mounted as it should be:
    // it would delete in the directory beneath. Not even a quarantined
    // one.
    let unmounted: fn(&mut SlotFacts) = |facts| facts.mount_point = false;
    let other_type: fn(&mut SlotFacts) = |facts| facts.ext4 = false;
    let other_owner: fn(&mut SlotFacts) = |facts| facts.root_uid = 0;
    for (change, field) in [
        (unmounted, "not_mounted"),
        (other_type, "not_ext4"),
        (other_owner, "wrong_owner"),
    ] {
        site.edit_facts("slot0", change);
        for request in [expect(did(2), 3), QUARANTINED] {
            let refused = runner.wipe("slot0", &request).await.expect_err("refused");
            assert_mismatch(&refused.refusal, field);
        }
        assert_eq!(
            site.marker_bytes("slot0"),
            before,
            "{field}: the marker is untouched"
        );
    }
    fs::remove_file(site.facts_dir().join("slot0.json")).expect("remove the facts");
    let refused = runner
        .wipe("slot0", &QUARANTINED)
        .await
        .expect_err("refused");
    assert_mismatch(&refused.refusal, "unreadable");

    // A wipe aimed at an owner's data requires the filesystem that
    // owner's marker recorded: another one mounted in its place is not
    // that owner's data.
    site.edit_facts("slot0", |facts| {
        facts.fsid = Some("ffffffffffffffff".to_owned());
    });
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("refused");
    assert_mismatch(&refused.refusal, "filesystem_changed");
    site.edit_facts("slot0", |facts| facts.total_bytes += 4096);
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("refused");
    assert_mismatch(&refused.refusal, "size_changed");
    assert_eq!(
        site.marker_bytes("slot0"),
        before,
        "the marker is untouched"
    );
    assert_eq!(site.creates(), 0, "no refusal made a container");

    // The administrator's quarantine option wipes the slot as it is,
    // whoever the marker names.
    let wiped = runner.wipe("slot0", &QUARANTINED).await.expect("wiped");
    assert_eq!(wiped.entries_removed, 5, "wiped");
    assert_eq!(site.marker_bytes("slot0"), None, "the marker is gone");
    site.set_facts("slot1", &healthy());
    runner
        .wipe("slot1", &QUARANTINED)
        .await
        .expect("another node's marker, with the option");
    assert_eq!(site.marker_bytes("slot1"), None, "replaced, then deleted");

    // The expected owner's own marker is accepted with a wipe begun, and
    // a wipe-only marker by any request: it names nobody.
    let mut begun = marker_for("slot0", did(2), 3);
    begun.wipe_begun_at = Some(ASSIGNED_AT);
    site.set_facts("slot0", &healthy());
    site.plant_marker(&begun);
    runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("a wipe begun earlier is finished");
    begun.owner = None;
    begun.generation = None;
    for request in [expect(did(3), 9), none] {
        site.plant_marker(&begun);
        runner
            .wipe("slot0", &request)
            .await
            .expect("a wipe-only marker is anyone's to finish");
        assert_eq!(site.marker_bytes("slot0"), None, "finished");
    }
}

#[tokio::test]
async fn e3b_29_a_busy_slot_is_not_reserved_wiped_or_mounted() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 1));

    // A wipe is running on slot0.
    site.set_wipe(Act::Hang);
    let waiting = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.wipe("slot0", &expect(did(2), 1)).await })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    let refused = runner
        .wipe("slot0", &expect(did(2), 1))
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 409, "conflict", None);
    let refusal = runner
        .reserve("slot0", &reserve_for(did(2), 1))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "conflict", None);
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_mismatch(&refusal, "marker");
    // The other slot is not held up, and neither is the owner: a wipe
    // holds no owner's turn while its container runs.
    runner
        .reserve("slot1", &reserve_for(did(3), 1))
        .await
        .expect("another slot is reserved meanwhile");
    runner
        .stop_owner(&did(2))
        .await
        .expect("an owner stop is not delayed");
    runner.list(Some(&did(2))).await.expect("nor a list");
    let refused = waiting
        .await
        .expect("joined")
        .expect_err("the wait ran out");
    assert_eq!(refused.refusal.code, "wipe_running", "{refused:?}");

    // A reserve is checking slot1's twin: a create for it is told to come
    // back, not that the slot is wrong.
    let site = Site::new();
    let runner = site.runner().await;
    site.set_check(Act::Hang);
    let waiting = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.reserve("slot0", &reserve_for(did(2), 1)).await })
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "conflict", None);
    let refusal = runner
        .reserve("slot0", &reserve_for(did(3), 1))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "conflict", None);
    let refused = runner
        .wipe("slot0", &QUARANTINED)
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 409, "conflict", None);
    assert_eq!(
        site.marker_bytes("slot0"),
        None,
        "nothing was written meanwhile"
    );
    waiting
        .await
        .expect("joined")
        .expect_err("the check never finished");
    // The flag is cleared when the call ends.
    site.set_check(Act::check(Some(0)));
    runner
        .reserve("slot0", &reserve_for(did(3), 1))
        .await
        .expect("free again");
}

#[tokio::test]
async fn e3b_29_a_name_held_by_a_container_that_is_not_the_runners_is_never_removed() {
    let site = Site::new();
    let runner = site.runner().await;
    // Something else holds the wipe container's name: a job-shaped
    // container of this node with no role label.
    let mut squatter = build_spec(&node(), BRIDGE, &request(did(3), lease(1)));
    squatter.name = slot_container_name(&node(), SlotRole::Wipe, "slot0");
    let name = squatter.name.clone();
    site.backend.adopt(squatter, ContainerState::Exited);

    let refused = runner
        .wipe("slot0", &QUARANTINED)
        .await
        .expect_err("refused");
    assert_refused(&refused.refusal, 409, "conflict", None);
    let refusal = runner
        .reserve("slot0", &reserve_for(did(2), 3))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 409, "conflict", None);
    assert_eq!(
        site.backend.state_of(&name),
        Some(ContainerState::Exited),
        "the container was not removed"
    );
    assert_eq!(site.creates(), 0, "and nothing was created over it");
}

// ---------------------------------------------------------------------
// The two routes on the socket
// ---------------------------------------------------------------------

struct ServedSlots {
    site: Site,
    socket: PathBuf,
    stop: Option<oneshot::Sender<()>>,
}

impl ServedSlots {
    async fn start() -> Self {
        let site = Site::new();
        let runner = site.runner().await;
        let socket = site.dir.path().join("runner.sock");
        let listener = bind_socket(&socket).expect("binds");
        let (stop, stopped) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = serve(listener, runner, async {
                let _ = stopped.await;
            })
            .await;
        });
        Self {
            site,
            socket,
            stop: Some(stop),
        }
    }

    fn client(&self) -> RunnerClient {
        RunnerClient::new(&self.socket).with_timeout(Duration::from_secs(10))
    }
}

impl Drop for ServedSlots {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

#[tokio::test]
async fn e3b_28_the_reserve_route_answers_on_the_socket() {
    let served = ServedSlots::start().await;
    let client = served.client();
    let ask = reserve_for(did(2), 3);

    let reserved = {
        let client = client.clone();
        blocking(move || client.reserve("slot0", &ask)).await
    }
    .expect("reserved");
    assert_eq!(reserved.usable_bytes, AVAIL, "{reserved:?}");
    let info = {
        let client = client.clone();
        blocking(move || client.info()).await
    }
    .expect("info");
    assert_eq!(info.slots.len(), 2, "both slots listed: {info:?}");
    assert_eq!(
        info.slots[0].marker,
        Some(SlotMarker {
            owner: did(2),
            generation: 3
        }),
        "the marker is reported"
    );

    let refused = {
        let client = client.clone();
        blocking(move || client.reserve("slot0", &reserve_for(did(3), 3))).await
    }
    .expect_err("another owner");
    assert!(
        matches!(
            &refused,
            ClientError::Refused { status: 409, code, field: Some(field), .. }
                if code == "workspace_mismatch" && field == "marker"
        ),
        "{refused:?}"
    );
    let refused = {
        let client = client.clone();
        blocking(move || client.reserve("slot7", &reserve_for(did(3), 3))).await
    }
    .expect_err("no such slot");
    assert!(
        matches!(&refused, ClientError::Refused { status: 404, code, .. } if code == "not_found"),
        "{refused:?}"
    );

    // Bodies that are not exactly the route's request never act.
    let socket = served.socket.clone();
    let creates = served.site.creates();
    let bodies: [&[u8]; 5] = [
        b"",
        b"{}",
        b"[1]",
        br#"{"owner":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","generation":1,"min_usable_bytes":1}"#,
        br#"{"owner":"79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","generation":1,"min_usable_bytes":1,"force":true}"#,
    ];
    for body in bodies {
        let (status, text) = post(&socket, "/v1/slots/slot1/reserve", body).await;
        assert_eq!(status, 400, "{text}");
        assert!(
            text.contains("\"code\":\"bad_request\"") && text.contains("\"field\":\"body\""),
            "{text}"
        );
    }
    let long = vec![b' '; 8192];
    let (status, _) = post(&socket, "/v1/slots/slot1/reserve", &long).await;
    assert_eq!(status, 400, "a body over the limit");
    let (status, _) = {
        let socket = socket.clone();
        blocking(move || raw(&socket, "GET", "/v1/slots/slot1/reserve", None)).await
    };
    assert_eq!(status, 405, "only POST");
    let (status, _) = post(&socket, "/v1/slots/slot1", b"{}").await;
    assert_eq!(status, 404, "no such route");
    assert_eq!(
        served.site.creates(),
        creates,
        "none of them made a container"
    );
    assert_eq!(served.site.marker_bytes("slot1"), None, "or a marker");
}

#[tokio::test]
async fn e3b_29_the_wipe_route_answers_on_the_socket_with_the_blocked_entries() {
    let served = ServedSlots::start().await;
    let client = served.client();
    served.site.plant_marker(&marker_for("slot0", did(2), 3));
    let entry = BlockedEntry {
        path: "a/b".to_owned(),
        reason: "not_owned".to_owned(),
    };
    served
        .site
        .set_wipe(Act::report(&Report::Wipe(WipeReport::blocked(
            4,
            entry.clone(),
        ))));

    let blocked = {
        let client = client.clone();
        blocking(move || client.wipe("slot0", &expect(did(2), 3))).await
    }
    .expect_err("blocked");
    assert!(
        matches!(
            &blocked,
            ClientError::Blocked { status: 409, code, blocked, .. }
                if code == "workspace_wipe_incomplete" && blocked == std::slice::from_ref(&entry)
        ),
        "{blocked:?}"
    );
    let body = serde_json::to_vec(&expect(did(2), 3)).expect("serialises");
    let (status, text) = post(&served.socket, "/v1/slots/slot0/wipe", &body).await;
    assert_eq!(status, 409, "{text}");
    assert!(
        text.contains(r#""blocked":[{"path":"a/b","reason":"not_owned"}]"#),
        "the entries are in error.blocked: {text}"
    );

    let refused = {
        let client = client.clone();
        blocking(move || client.wipe("slot0", &expect(did(3), 3))).await
    }
    .expect_err("another owner");
    assert!(
        matches!(
            &refused,
            ClientError::Refused { status: 409, code, field: Some(field), .. }
                if code == "workspace_mismatch" && field == "marker"
        ),
        "{refused:?}"
    );
    let body = serde_json::to_vec(&expect(did(3), 3)).expect("serialises");
    let (_, text) = post(&served.socket, "/v1/slots/slot0/wipe", &body).await;
    assert!(
        !text.contains("blocked"),
        "no blocked member without entries: {text}"
    );

    served.site.set_wipe(Act::emptied(9));
    let wiped = {
        let client = client.clone();
        blocking(move || client.wipe("slot0", &expect(did(2), 3))).await
    }
    .expect("wiped");
    assert_eq!(
        wiped,
        Wiped {
            slot: "slot0".to_owned(),
            entries_removed: 9
        },
        "the answer"
    );

    // The body must name `expect`, and nothing unknown.
    let creates = served.site.creates();
    let bodies: [&[u8]; 4] = [
        b"",
        b"{}",
        br#"{"quarantined":true}"#,
        br#"{"expect":null,"quarantined":true,"force":true}"#,
    ];
    for body in bodies {
        let (status, text) = post(&served.socket, "/v1/slots/slot1/wipe", body).await;
        assert_eq!(status, 400, "{text}");
        assert!(text.contains("\"field\":\"body\""), "{text}");
    }
    assert_eq!(
        served.site.creates(),
        creates,
        "a malformed wipe never starts a container"
    );
    let (status, text) = post(
        &served.socket,
        "/v1/slots/slot9/wipe",
        br#"{"expect":null,"quarantined":true}"#,
    )
    .await;
    assert_eq!(status, 404, "a slot the runner does not have: {text}");
}

// ---------------------------------------------------------------------
// The security review's findings, runner half (L1, L2, L3, I1)
// ---------------------------------------------------------------------

/// L1: an empty slot whose root still carries something of a previous
/// owner's is not free. The reserve is the backstop behind the wipe.
#[tokio::test]
async fn e3b_28_l1_reserve_refuses_a_slot_whose_root_carries_a_previous_owners_metadata() {
    let site = Site::new();
    let runner = site.runner().await;
    let ask = reserve_for(did(2), 3);

    let attributes: fn(&mut CheckReport) = |report| report.root_attributes = Some(2);
    let acl_only: fn(&mut CheckReport) = |report| report.root_attributes = Some(1);
    let flags: fn(&mut CheckReport) = |report| report.root_flags = Some(0x80);
    let open_mode: fn(&mut CheckReport) = |report| report.root_mode = 0o755;
    let sticky: fn(&mut CheckReport) = |report| report.root_mode = 0o1700;
    let tighter: fn(&mut CheckReport) = |report| report.root_mode = 0o500;
    let attributes_unknown: fn(&mut CheckReport) = |report| report.root_attributes = None;
    let flags_unknown: fn(&mut CheckReport) = |report| report.root_flags = None;
    for (change, what) in [
        (attributes, "user attributes on the root"),
        (acl_only, "an ACL on the root"),
        (flags, "an inode flag on the root"),
        (open_mode, "a root open to others"),
        (sticky, "a sticky root"),
        (tighter, "a root its owner cannot write"),
        (attributes_unknown, "attributes that could not be listed"),
        (flags_unknown, "flags that could not be read"),
    ] {
        let mut report = check_report(Some(0));
        change(&mut report);
        site.set_check(Act::report(&Report::Check(report)));
        let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
        assert_mismatch(&refusal, "not_empty");
        assert_eq!(site.marker_bytes("slot0"), None, "{what}: no marker");
    }
    // A report from a check that does not say (the shape before these
    // members existed) is not proof of a clean root.
    let silent = br#"{"mode":"check","version":1,"entries":0,"root_uid":65532,"root_mode":448,"f_type":61267,"total_bytes":1182793728,"avail_bytes":1077936128,"fsid":"0123456789abcdef"}"#;
    site.set_check(Act::Exit {
        code: 0,
        report: Some(silent.to_vec()),
    });
    let refusal = runner.reserve("slot0", &ask).await.expect_err("refused");
    assert_mismatch(&refusal, "not_empty");
    assert_eq!(
        site.marker_bytes("slot0"),
        None,
        "a silent report: no marker"
    );

    // The same slot, clean.
    site.set_check(Act::check(Some(0)));
    runner.reserve("slot0", &ask).await.expect("reserved");
    assert!(site.marker("slot0").is_some(), "the marker is written");
}

/// L2: the daemon binds a slot through its own mount namespace. Its view
/// is compared with the runner's before the first job mounts a slot after
/// the runner starts, and again when the runner's view changes; and not
/// before every job.
#[tokio::test]
async fn e3b_28_l2_the_daemons_view_is_compared_again_before_the_first_mount_after_a_start() {
    let site = Site::new();
    let probe = ComparingProbe(FakeSlotProbe::new(site.facts_dir()));
    let runner = site.runner_with(Box::new(probe)).await;
    // Reserved before this runner started: nothing in its memory says the
    // daemon's view was ever compared.
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let checks = |site: &Site| {
        site.started()
            .iter()
            .filter(|started| started.command == "check-slot")
            .count()
    };
    let jobs = |site: &Site| {
        site.backend
            .created_specs()
            .iter()
            .filter(|spec| spec.cmd.is_empty())
            .count()
    };

    // The daemon resolves the slot's path to something else: the
    // directory beneath the mount, or another filesystem of the same size.
    let tmpfs: fn(&mut CheckReport) = |report| report.f_type = 0x0102_1994;
    let other_fs: fn(&mut CheckReport) = |report| report.fsid = Some("ffffffffffffffff".to_owned());
    for (n, change) in [tmpfs, other_fs].into_iter().enumerate() {
        let mut report = check_report(Some(7));
        change(&mut report);
        site.set_check(Act::report(&Report::Check(report)));
        let refusal = runner
            .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
            .await
            .expect_err("refused");
        assert_mismatch(&refusal, "daemon_view_differs");
        assert_eq!(checks(&site), n + 1, "a check container ran");
        assert_eq!(jobs(&site), 0, "no job was given the slot");
    }
    // A check that says nothing proves nothing: no job, and nothing held
    // against the slot.
    site.set_check(Act::Exit {
        code: 1,
        report: None,
    });
    let refusal = runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect_err("refused");
    assert_refused(&refusal, 502, "daemon_error", None);
    assert_eq!(jobs(&site), 0, "no job was given the slot");
    assert!(site.marker("slot0").is_some(), "the marker is untouched");

    // The same filesystem in both views. The slot holds the owner's
    // data, which is no reason to refuse: only the filesystem is compared.
    site.set_check(Act::check(Some(7)));
    let before = checks(&site);
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(checks(&site), before + 1, "compared once");
    assert_eq!(jobs(&site), 1, "and the job has the slot");
    let check = site
        .backend
        .created_specs()
        .into_iter()
        .rev()
        .find(|spec| spec.cmd == ["check-slot"])
        .expect("the check container's spec");
    assert!(
        check.mounts[0].target == WORKSPACE_TARGET && check.mounts[0].read_only,
        "the check mounts the slot read-only, beside a job that writes it: {:?}",
        check.mounts
    );
    assert_eq!(
        site.backend
            .state_of(&slot_container_name(&node(), SlotRole::Check, "slot0")),
        None,
        "the check container is gone"
    );

    // The next jobs of that slot run no check container.
    for n in 2..=4 {
        runner
            .create(create_with(did(2), lease(n), "slot0", WorkspaceMode::Read))
            .await
            .expect("created");
    }
    assert_eq!(checks(&site), before + 1, "no container per job");
    assert_eq!(jobs(&site), 4, "four jobs");

    // The slot is mounted again on the host, as the runner sees it: the
    // earlier comparison no longer covers it.
    site.edit_facts("slot0", |facts| facts.mount_id = Some(42));
    runner
        .create(create_with(did(2), lease(5), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(checks(&site), before + 2, "compared again after a remount");
    runner
        .create(create_with(did(2), lease(6), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(checks(&site), before + 2, "and then not again");

    // A runner that reserved the slot itself compared the views then.
    let fresh = Site::new();
    let probe = ComparingProbe(FakeSlotProbe::new(fresh.facts_dir()));
    let runner = fresh.runner_with(Box::new(probe)).await;
    runner
        .reserve("slot0", &reserve_for(did(2), 1))
        .await
        .expect("reserved");
    assert_eq!(checks(&fresh), 1, "the reserve's check");
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(checks(&fresh), 1, "the first job needs no second one");
    // A runner started afterwards on the same marker has compared nothing.
    let probe = ComparingProbe(FakeSlotProbe::new(fresh.facts_dir()));
    let restarted = fresh.runner_with(Box::new(probe)).await;
    restarted
        .create(create_with(did(2), lease(2), "slot0", WorkspaceMode::Write))
        .await
        .expect("created");
    assert_eq!(checks(&fresh), 2, "the first job after a start is checked");
}

/// L3: a wipe container's `emptied` deletes the marker only when it names
/// the filesystem the runner sees at the slot.
#[tokio::test]
async fn e3b_29_l3_the_marker_is_deleted_only_when_the_wipe_names_the_slots_filesystem() {
    let site = Site::new();
    let probe = ComparingProbe(FakeSlotProbe::new(site.facts_dir()));
    let runner = site.runner_with(Box::new(probe)).await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let ask = expect(did(2), 3);

    let unnamed = WipeReport::emptied(4);
    let elsewhere = WipeReport::emptied(4).on(Filesystem {
        f_type: EXT4_MAGIC,
        fsid: Some("ffffffffffffffff".to_owned()),
    });
    // The directory beneath an unmounted slot, on the host's filesystem.
    let beneath = WipeReport::emptied(4).on(Filesystem {
        f_type: 0x0102_1994,
        fsid: Some(FSID.to_owned()),
    });
    let no_identity = WipeReport::emptied(4).on(Filesystem {
        f_type: EXT4_MAGIC,
        fsid: None,
    });
    for (report, what) in [
        (unnamed, "a report that names no filesystem"),
        (elsewhere, "another filesystem"),
        (beneath, "not ext4"),
        (no_identity, "no identity where the runner sees one"),
    ] {
        site.set_wipe(Act::report(&Report::Wipe(report)));
        let refused = runner.wipe("slot0", &ask).await.expect_err("refused");
        assert_refused(&refused.refusal, 500, "wipe_failed", None);
        let kept = site
            .marker("slot0")
            .unwrap_or_else(|| panic!("{what}: the marker is kept"));
        assert_eq!(
            kept.identity(),
            Some(SlotMarker {
                owner: did(2),
                generation: 3
            }),
            "{what}: still the owner's"
        );
        assert!(kept.wipe_begun_at.is_some(), "{what}: and not mountable");
    }

    // The slot's own filesystem.
    site.set_wipe(Act::report(&Report::Wipe(
        WipeReport::emptied(4).on(slot_filesystem()),
    )));
    let wiped = runner.wipe("slot0", &ask).await.expect("wiped");
    assert_eq!(wiped.entries_removed, 4, "the count");
    assert_eq!(site.marker_bytes("slot0"), None, "the marker is deleted");

    // The slot the runner sees after the wipe must be that filesystem
    // too: here another one is mounted at the slot while the wipe runs.
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let script = Arc::clone(&site.script);
    let facts = site.facts_dir().join("slot0.json");
    let replaced = serde_json::to_vec(&SlotFacts {
        fsid: Some("ffffffffffffffff".to_owned()),
        mount_id: Some(99),
        ..healthy()
    })
    .expect("serialises");
    site.backend.set_program(move |spec: &ContainerSpec| {
        let report = &spec
            .mounts
            .iter()
            .find(|m| m.target == WIPE_REPORT_TARGET)?
            .source;
        fs::write(&facts, &replaced).expect("replace the slot during the wipe");
        let act = script
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wipe
            .clone();
        match act {
            Act::Exit {
                code,
                report: Some(bytes),
            } => {
                fs::write(report, bytes).expect("the report");
                Some(code)
            }
            _ => None,
        }
    });
    let refused = runner.wipe("slot0", &ask).await.expect_err("refused");
    assert_refused(&refused.refusal, 500, "wipe_failed", None);
    assert!(
        site.marker("slot0").is_some(),
        "the marker is kept when the slot changed under the wipe"
    );

    // A quarantined slot is wiped as it is: its marker may record a
    // filesystem that is no longer there, and the report is compared with
    // what the runner sees.
    let other = Site::new();
    let probe = ComparingProbe(FakeSlotProbe::new(other.facts_dir()));
    let runner = other.runner_with(Box::new(probe)).await;
    let mut stale = marker_for("slot1", did(2), 3);
    stale.fsid = Some("1111111111111111".to_owned());
    other.plant_marker(&stale);
    other.set_wipe(Act::report(&Report::Wipe(WipeReport::emptied(2).on(
        Filesystem {
            f_type: EXT4_MAGIC,
            fsid: stale.fsid.clone(),
        },
    ))));
    let refused = runner
        .wipe("slot1", &QUARANTINED)
        .await
        .expect_err("the marker's filesystem is not the slot's");
    assert_refused(&refused.refusal, 500, "wipe_failed", None);
    other.set_wipe(Act::report(&Report::Wipe(
        WipeReport::emptied(2).on(slot_filesystem()),
    )));
    runner.wipe("slot1", &QUARANTINED).await.expect("wiped");
    assert_eq!(other.marker_bytes("slot1"), None, "the marker is deleted");
}

/// I1: whatever a report file holds, the entry the runner answers with
/// is printable.
#[tokio::test]
async fn e3b_29_i1_a_blocked_entry_is_answered_in_printable_characters_only() {
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    // As the walk writes it: already escaped. It is passed on unchanged.
    let written = BlockedEntry {
        path: "up\\x1b[2J\\x0a\\xe2\\x80\\xaedown/a\\x5cb".to_owned(),
        reason: "mount_point".to_owned(),
    };
    site.set_wipe(Act::report(&Report::Wipe(WipeReport::blocked(
        1,
        written.clone(),
    ))));
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("blocked");
    assert_eq!(
        refused.blocked,
        [written],
        "the walk's own escapes are kept"
    );

    // As something else might write it: raw controls in both members.
    site.set_wipe(Act::report(&Report::Wipe(WipeReport::blocked(
        1,
        BlockedEntry {
            path: "up\u{1b}[2J\n\u{202e}down".to_owned(),
            reason: "mount\u{7}_point\r".to_owned(),
        },
    ))));
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("blocked");
    assert_eq!(refused.blocked.len(), 1, "one entry");
    assert_eq!(
        refused.blocked[0].path, "up\\x1b[2J\\x0a\\xe2\\x80\\xaedown",
        "the path"
    );
    assert_eq!(
        refused.blocked[0].reason, "mount\\x07_point\\x0d",
        "the reason"
    );
    for text in [&refused.blocked[0].path, &refused.blocked[0].reason] {
        assert!(
            text.chars().all(|ch| ch == ' ' || ch.is_ascii_graphic()),
            "printable: {text:?}"
        );
    }
}

// ---------------------------------------------------------------------
// Step 4b: the member skill store follows the slot
// ---------------------------------------------------------------------

/// Where the member skill store appears in a workspace worker.
const MEMBER_SKILLS_TARGET: &str = "/var/lib/stratum-skills-member";

/// The member-store mount and variable of every container made so far,
/// by owner (hex): `(owner, role, mount sources at the target, has the
/// variable)`.
fn member_store_of_each(site: &Site) -> Vec<(String, String, Vec<String>, bool)> {
    site.backend
        .created_specs()
        .iter()
        .filter(|spec| spec.labels.contains_key(LABEL_OWNER))
        .map(|spec| {
            (
                spec.labels[LABEL_OWNER].clone(),
                spec.labels.get(LABEL_ROLE).cloned().unwrap_or_default(),
                spec.mounts
                    .iter()
                    .filter(|m| m.target == MEMBER_SKILLS_TARGET)
                    .map(|m| m.source.clone())
                    .collect(),
                spec.env.names().contains(&"STRATUM_SKILLS_MEMBER_STORE"),
            )
        })
        .collect()
}

/// S1: each member's workspace mounts the member store of its own slot and
/// no other, read-write; a job of the same member on the same slot gets
/// neither the mount nor the variable.
#[tokio::test]
async fn s1_a_member_store_is_mounted_only_in_its_own_members_workspace_and_never_in_a_job() {
    let site = Site::new();
    let extras = WorkspaceExtras {
        member_skills_root: Some("/var/lib/stratum-skills-member".to_owned()),
        ..WorkspaceExtras::default()
    };
    let runner = site.workspace_runner(extras).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    site.plant_marker(&marker_for("slot1", did(3), 1));

    for (owner, slot) in [(did(2), "slot0"), (did(3), "slot1")] {
        let ensured = runner
            .ensure_workspace(&WorkspaceEnsureRequest {
                owner,
                generation: 1,
                slot: slot.to_owned(),
            })
            .await
            .expect("the workspace starts");
        assert!(!ensured.reused);
    }
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("a job on the member's own slot");

    let store = |slot: &str| vec![format!("/var/lib/stratum-skills-member/{slot}")];
    let workspace = ROLE_WORKSPACE.to_owned();
    let found = member_store_of_each(&site);
    let of = |owner: DidNostr, role: &str| -> Vec<_> {
        found
            .iter()
            .filter(|(hex, found_role, _, _)| *hex == owner.to_hex() && found_role == role)
            .map(|(_, _, sources, named)| (sources.clone(), *named))
            .collect()
    };
    assert_eq!(
        of(did(2), &workspace),
        [(store("slot0"), true)],
        "the first member's workspace: its own slot's store only"
    );
    assert_eq!(
        of(did(3), &workspace),
        [(store("slot1"), true)],
        "the second member's workspace: its own slot's store only"
    );
    let jobs: Vec<_> = found
        .iter()
        .filter(|(_, role, _, _)| *role != workspace)
        .collect();
    assert!(!jobs.is_empty(), "the job was made");
    for (owner, role, sources, named) in jobs {
        assert!(
            sources.is_empty() && !named,
            "a job ({role:?} of {owner}) has no member store: {sources:?} {named}"
        );
    }
    for spec in site.backend.created_specs() {
        for mount in spec
            .mounts
            .iter()
            .filter(|m| m.target == MEMBER_SKILLS_TARGET)
        {
            assert!(!mount.read_only, "read-write for its member");
        }
        assert!(
            spec.mounts.iter().all(|m| m.target == MEMBER_SKILLS_TARGET
                || !m.source.starts_with("/var/lib/stratum-skills-member")),
            "the store is mounted nowhere else: {:?}",
            spec.mounts
        );
    }
}

/// With the option off, a workspace worker has no member store and no
/// environment at all: the worker of before.
#[tokio::test]
async fn a_workspace_without_the_member_store_option_has_no_mount_and_no_variable() {
    let site = Site::new();
    let runner = site.workspace_runner(WorkspaceExtras::default()).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .ensure_workspace(&WorkspaceEnsureRequest {
            owner: did(2),
            generation: 1,
            slot: "slot0".to_owned(),
        })
        .await
        .expect("the workspace starts");
    let specs: Vec<ContainerSpec> = site
        .backend
        .created_specs()
        .into_iter()
        .filter(|spec| spec.labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE))
        .collect();
    assert_eq!(specs.len(), 1);
    let targets: Vec<&str> = specs[0].mounts.iter().map(|m| m.target.as_str()).collect();
    assert_eq!(targets, ["/workspace"], "the slot alone");
    assert!(specs[0].env.expose().is_empty(), "{:?}", specs[0].env);
}

/// Finding 2: a controller proving an owner's work stopped must see the
/// owner's workspace worker. It has no lease or installation, so it is not
/// a job entry; the list shows it in `workspaces`, for its owner only.
#[tokio::test]
async fn a_running_workspace_worker_is_listed_apart_from_the_jobs() {
    let site = Site::new();
    let runner = site.workspace_runner(WorkspaceExtras::default()).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .ensure_workspace(&WorkspaceEnsureRequest {
            owner: did(2),
            generation: 1,
            slot: "slot0".to_owned(),
        })
        .await
        .expect("the workspace starts");

    let own = runner.list(Some(&did(2))).await.expect("listed");
    assert!(own.containers.is_empty(), "it is no job entry");
    assert_eq!(own.workspaces.len(), 1, "{own:?}");
    let worker = &own.workspaces[0];
    assert_eq!(
        (
            worker.owner,
            worker.generation,
            worker.state,
            worker.slot.as_deref()
        ),
        (did(2), 1, ContainerState::Running, Some("slot0"))
    );
    let other = runner.list(Some(&did(3))).await.expect("listed");
    assert!(other.workspaces.is_empty(), "another owner's list");
    let all = runner.list(None).await.expect("listed");
    assert_eq!(all.workspaces.len(), 1, "the unscoped list");
}

// ---------------------------------------------------------------------
// Member directories: a wipe empties them, and a slot is not handed on
// with anything in them
// ---------------------------------------------------------------------

const AUTH_ROOT: &str = "/var/lib/stratum-auth";
const CACHE_ROOT: &str = "/var/lib/stratum-cache";
const SKILLS_ROOT: &str = "/var/lib/stratum-skills-member";

/// A runner configured with all three member directory roots.
fn all_roots() -> WorkspaceExtras {
    WorkspaceExtras {
        auth_root: Some(AUTH_ROOT.to_owned()),
        cache_root: Some(CACHE_ROOT.to_owned()),
        member_skills_root: Some(SKILLS_ROOT.to_owned()),
        ..WorkspaceExtras::default()
    }
}

/// A wipe container that emptied the slot of `in_slot` entries and says
/// `directories` of the member directories.
fn wipe_saying(in_slot: u64, directories: Vec<DirectoryWipe>) -> Act {
    let mut report = WipeReport::emptied(in_slot);
    report.directories = directories;
    Act::report(&Report::Wipe(report))
}

/// A check container that found the slot empty and says `directories` of
/// the member directories.
fn check_saying(directories: Vec<DirectoryCheck>) -> Act {
    let mut report = check_report(Some(0));
    report.directories = directories;
    Act::report(&Report::Check(report))
}

/// What a check finds in a member directory that holds nothing.
fn nothing_in(name: MemberDir) -> DirectoryCheck {
    DirectoryCheck {
        name,
        entries: Some(0),
        root_mode: 0o700,
        root_attributes: Some(0),
        root_flags: Some(0),
    }
}

/// The mounts of a one-off container after the slot and the report:
/// `(target, source, read-only)`.
fn member_mounts(spec: &ContainerSpec) -> Vec<(&str, &str, bool)> {
    spec.mounts[2..]
        .iter()
        .map(|mount| {
            (
                mount.target.as_str(),
                mount.source.as_str(),
                mount.read_only,
            )
        })
        .collect()
}

fn kept_for(site: &Site, slot: &str, owner: DidNostr, generation: u64) {
    let kept = site.marker(slot).expect("the marker is kept");
    assert_eq!(
        kept.identity(),
        Some(SlotMarker { owner, generation }),
        "still the owner's"
    );
    assert!(kept.wipe_begun_at.is_some(), "and records the wipe");
}

#[tokio::test]
async fn a_wipe_container_is_given_the_slots_own_member_directories_and_told_their_names() {
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    site.plant_marker(&marker_for("slot1", did(2), 3));
    site.set_wipe(wipe_saying(
        5,
        MemberDir::ALL
            .map(|name| DirectoryWipe::emptied(name, 1))
            .to_vec(),
    ));
    runner
        .wipe("slot1", &expect(did(2), 3))
        .await
        .expect("wiped");

    let specs = site.backend.created_specs();
    assert_eq!(specs.len(), 1, "the wipe container alone");
    let spec = &specs[0];
    assert_eq!(
        spec.cmd,
        ["wipe-slot", "--member-dirs", "auth,cache,member-skills"],
        "told exactly which directories it was given"
    );
    assert_eq!(
        member_mounts(spec),
        [
            (
                "/run/stratum-wipe/member/auth",
                "/var/lib/stratum-auth/slot1",
                false
            ),
            (
                "/run/stratum-wipe/member/cache",
                "/var/lib/stratum-cache/slot1",
                false
            ),
            (
                "/run/stratum-wipe/member/member-skills",
                "/var/lib/stratum-skills-member/slot1",
                false
            ),
        ],
        "that slot's directory under each root, read-write, at its fixed path"
    );
    assert!(
        !spec
            .mounts
            .iter()
            .any(|mount| mount.source.ends_with("slot0")
                || [AUTH_ROOT, CACHE_ROOT, SKILLS_ROOT].contains(&mount.source.as_str())),
        "never another slot's directory, never a root itself: {:?}",
        spec.mounts
    );
    // In every other respect it is the wipe container of a runner without
    // member directories.
    let report = format!("{}/markers/reports/slot1.json", site.root().display());
    let plain = oneoff_spec(
        &node(),
        SlotRole::Wipe,
        "slot1",
        &wipe_image(),
        OneOffSources {
            slot: &site.source("slot1"),
            report: &report,
            member_dirs: &[],
        },
    );
    let mut rest = spec.clone();
    rest.cmd.truncate(1);
    rest.mounts.truncate(2);
    assert_eq!(expected(&rest), expected(&plain), "the same profile");
    assert_eq!(
        (&rest.name, &rest.cmd, &rest.labels, rest.env.names()),
        (&plain.name, &plain.cmd, &plain.labels, plain.env.names()),
        "the same name, command, labels and (no) environment"
    );

    // A runner with one root gives only that one.
    let site = Site::new();
    let runner = site
        .workspace_runner(WorkspaceExtras {
            cache_root: Some(format!("{CACHE_ROOT}/")),
            ..WorkspaceExtras::default()
        })
        .await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    site.set_wipe(wipe_saying(
        0,
        vec![DirectoryWipe::emptied(MemberDir::Cache, 0)],
    ));
    runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("wiped");
    let specs = site.backend.created_specs();
    assert_eq!(specs[0].cmd, ["wipe-slot", "--member-dirs", "cache"]);
    assert_eq!(
        member_mounts(&specs[0]),
        [(
            "/run/stratum-wipe/member/cache",
            "/var/lib/stratum-cache/slot0",
            false
        )],
        "the one configured"
    );
}

#[tokio::test]
async fn a_wipe_frees_the_slot_only_when_every_member_directory_is_reported_emptied() {
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    let emptied = |name| DirectoryWipe::emptied(name, 0);
    let stuck = |name, path: &str, reason: &str| {
        DirectoryWipe::blocked(
            name,
            4,
            BlockedEntry {
                path: path.to_owned(),
                reason: reason.to_owned(),
            },
        )
    };

    // A directory the wipe could not empty: the slot is not freed, and
    // the entry is named as its member knew it.
    site.set_wipe(wipe_saying(
        5,
        vec![
            stuck(MemberDir::Auth, ".", "not_owned"),
            stuck(MemberDir::Cache, "e3b29-canary-pkg/held", "mount_point"),
            emptied(MemberDir::MemberSkills),
        ],
    ));
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("a member directory is not empty");
    assert_refused(&refused.refusal, 409, "workspace_wipe_incomplete", None);
    assert_eq!(
        refused.blocked,
        [
            BlockedEntry {
                path: "/workspace/.stratum-auth".to_owned(),
                reason: "not_owned".to_owned(),
            },
            BlockedEntry {
                path: "/cache/e3b29-canary-pkg/held".to_owned(),
                reason: "mount_point".to_owned(),
            },
        ],
        "each entry, under the directory's path in the workspace"
    );
    kept_for(&site, "slot0", did(2), 3);
    assert!(
        !logs().contains("e3b29-canary-pkg"),
        "a tenant's file name is never logged"
    );

    // The slot's own entry comes first, then the directories'.
    let mut both = WipeReport::blocked(
        1,
        BlockedEntry {
            path: "in/slot".to_owned(),
            reason: "io_error".to_owned(),
        },
    );
    both.directories = vec![
        emptied(MemberDir::Auth),
        emptied(MemberDir::Cache),
        stuck(MemberDir::MemberSkills, "skill/x", "io_error"),
    ];
    site.set_wipe(Act::report(&Report::Wipe(both)));
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("blocked in both");
    let paths: Vec<&str> = refused.blocked.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        ["in/slot", "/var/lib/stratum-skills-member/skill/x"],
        "a slot's entry is relative; a directory's begins with a slash"
    );
    kept_for(&site, "slot0", did(2), 3);

    // A report that does not speak of every directory given, or speaks of
    // one that was not, has shown nothing: a failed wipe.
    for (act, what) in [
        (
            Act::emptied(5),
            "no directory at all, as an image that does not know them writes",
        ),
        (
            wipe_saying(5, vec![emptied(MemberDir::Auth), emptied(MemberDir::Cache)]),
            "one directory missing",
        ),
    ] {
        site.set_wipe(act);
        let refused = runner
            .wipe("slot0", &expect(did(2), 3))
            .await
            .expect_err(what);
        assert_refused(&refused.refusal, 500, "wipe_failed", None);
        assert!(refused.blocked.is_empty(), "{what}: nothing named");
        kept_for(&site, "slot0", did(2), 3);
    }

    // Every one emptied: the slot is free, and the count is the slot's
    // entries and the directories' together.
    site.set_wipe(wipe_saying(
        5,
        vec![
            DirectoryWipe::emptied(MemberDir::Auth, 7),
            DirectoryWipe::emptied(MemberDir::Cache, 0),
            DirectoryWipe::emptied(MemberDir::MemberSkills, 2),
        ],
    ));
    let wiped = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect("everything emptied");
    assert_eq!(
        wiped,
        Wiped {
            slot: "slot0".to_owned(),
            entries_removed: 14,
        }
    );
    assert_eq!(site.marker_bytes("slot0"), None, "the marker is gone");

    // A runner that gave no directory does not accept a report about one.
    let site = Site::new();
    let runner = site.runner().await;
    site.plant_marker(&marker_for("slot0", did(2), 3));
    site.set_wipe(wipe_saying(5, vec![emptied(MemberDir::Cache)]));
    let refused = runner
        .wipe("slot0", &expect(did(2), 3))
        .await
        .expect_err("a directory nobody asked about");
    assert_refused(&refused.refusal, 500, "wipe_failed", None);
    kept_for(&site, "slot0", did(2), 3);
}

#[tokio::test]
async fn a_reserve_refuses_a_slot_whose_member_directory_holds_anything() {
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    let all_empty = || MemberDir::ALL.map(nothing_in).to_vec();
    let with = |change: &dyn Fn(&mut DirectoryCheck)| {
        let mut directories = all_empty();
        change(&mut directories[1]);
        directories
    };

    let cases: [DirectoryChange<'_>; 5] = [
        (&|found| found.entries = Some(3), "entries"),
        (&|found| found.entries = None, "unreadable"),
        (
            &|found| found.root_mode = 0o755,
            "a mode its member widened",
        ),
        (
            &|found| found.root_attributes = Some(1),
            "an attribute on the directory",
        ),
        (
            &|found| found.root_flags = None,
            "flags that could not be read",
        ),
    ];
    for (change, what) in cases {
        site.set_check(check_saying(with(change)));
        let refused = runner
            .reserve("slot1", &reserve_for(did(2), 3))
            .await
            .expect_err(what);
        assert_mismatch(&refused, "not_empty");
        assert_eq!(site.marker_bytes("slot1"), None, "{what}: no marker");
    }
    assert!(
        logs().contains("a member directory of the slot holds a previous member's data"),
        "the runner's log says which kind of thing was found"
    );

    // A report that does not say what each directory holds is a failed
    // check, which says nothing against the slot.
    for (act, what) in [
        (Act::check(Some(0)), "no directory at all"),
        (
            check_saying(vec![nothing_in(MemberDir::Auth)]),
            "two directories missing",
        ),
    ] {
        site.set_check(act);
        let refused = runner
            .reserve("slot1", &reserve_for(did(2), 3))
            .await
            .expect_err(what);
        assert_refused(&refused, 502, "daemon_error", None);
        assert_eq!(site.marker_bytes("slot1"), None, "{what}: no marker");
    }

    // Each empty and clean: reserved. The check container had them
    // read-only.
    site.set_check(check_saying(all_empty()));
    runner
        .reserve("slot1", &reserve_for(did(2), 3))
        .await
        .expect("reserved");
    let specs = site.backend.created_specs();
    let last = specs.last().expect("a check container");
    assert_eq!(
        last.cmd,
        ["check-slot", "--member-dirs", "auth,cache,member-skills"]
    );
    assert_eq!(
        member_mounts(last),
        [
            (
                "/run/stratum-wipe/member/auth",
                "/var/lib/stratum-auth/slot1",
                true
            ),
            (
                "/run/stratum-wipe/member/cache",
                "/var/lib/stratum-cache/slot1",
                true
            ),
            (
                "/run/stratum-wipe/member/member-skills",
                "/var/lib/stratum-skills-member/slot1",
                true
            ),
        ],
        "read-only: a check changes nothing"
    );
    assert!(last.mounts[0].read_only, "as the slot is");
}

/// The check that compares the daemon's view of a slot before a job
/// mounts it concerns the slot alone: the slot is its owner's, in use, and
/// so are its member directories.
#[tokio::test]
async fn the_check_before_a_job_mounts_a_slot_is_given_no_member_directory() {
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("the job is made");
    let specs = site.backend.created_specs();
    let checks: Vec<&ContainerSpec> = specs
        .iter()
        .filter(|spec| spec.cmd.first().map(String::as_str) == Some("check-slot"))
        .collect();
    assert_eq!(checks.len(), 1, "one check of the daemon's view");
    assert_eq!(checks[0].cmd, ["check-slot"], "the subcommand alone");
    assert_eq!(checks[0].mounts.len(), 2, "the slot and the report");
}

/// The directories a wipe empties are the directories the slot's worker
/// mounted: the same host paths, formed in one place.
#[tokio::test]
async fn a_wipe_empties_the_very_directories_the_slots_worker_mounted() {
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    site.plant_marker(&marker_for("slot1", did(2), 1));
    runner
        .ensure_workspace(&WorkspaceEnsureRequest {
            owner: did(2),
            generation: 1,
            slot: "slot1".to_owned(),
        })
        .await
        .expect("the workspace starts");
    let worker = site
        .backend
        .created_specs()
        .into_iter()
        .find(|spec| spec.labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE))
        .expect("the worker");
    let in_worker = |target: &str| {
        worker
            .mounts
            .iter()
            .find(|mount| mount.target == target)
            .map(|mount| mount.source.clone())
            .expect("mounted in the worker")
    };
    let mounted = [
        in_worker("/workspace/.stratum-auth"),
        in_worker("/cache"),
        in_worker("/var/lib/stratum-skills-member"),
    ];

    // The same runner configuration on a daemon with no container left:
    // the member has gone, and the slot is wiped.
    let site = Site::new();
    let runner = site.workspace_runner(all_roots()).await;
    site.plant_marker(&marker_for("slot1", did(2), 1));
    site.set_wipe(wipe_saying(
        0,
        MemberDir::ALL
            .map(|name| DirectoryWipe::emptied(name, 0))
            .to_vec(),
    ));
    runner
        .wipe("slot1", &expect(did(2), 1))
        .await
        .expect("wiped");
    let specs = site.backend.created_specs();
    let wipe = specs
        .iter()
        .find(|spec| spec.cmd.first().map(String::as_str) == Some("wipe-slot"))
        .expect("the wipe container");
    let emptied: Vec<&str> = member_mounts(wipe)
        .into_iter()
        .map(|(_, source, _)| source)
        .collect();
    assert_eq!(emptied, mounted, "the same three host paths");
}

/// The whole hand-over on real directories: the fake daemon runs nothing,
/// so here its program is the runner's own `wipe-slot` and `check-slot`
/// code, given each mount's source where a container would find its
/// target (as `stratum-fake-docker` does).
#[tokio::test]
async fn a_slot_handed_to_another_member_carries_nothing_of_the_previous_members() {
    let site = Site::new();
    let roots = site.dir.path().join("member");
    let outside = site.dir.path().join("outside");
    fs::create_dir(&outside).expect("outside");
    fs::write(outside.join("kept"), b"not the member's").expect("a file outside");
    let extras = WorkspaceExtras {
        auth_root: Some(roots.join("auth").display().to_string()),
        cache_root: Some(roots.join("cache").display().to_string()),
        member_skills_root: Some(roots.join("skills").display().to_string()),
        ..WorkspaceExtras::default()
    };
    // As the operator makes them: one per slot under each root, 0700.
    let dir_of = |kind: &str, slot: &str| roots.join(kind).join(slot);
    for kind in ["auth", "cache", "skills"] {
        for slot in ["slot0", "slot1"] {
            fs::create_dir_all(dir_of(kind, slot)).expect("a member directory");
            fs::set_permissions(dir_of(kind, slot), fs::Permissions::from_mode(0o700))
                .expect("mode");
        }
    }
    fs::set_permissions(site.root().join("slot1"), fs::Permissions::from_mode(0o700))
        .expect("the slot's mode");

    // What the first member left behind, in slot1's directories and in
    // the slot; slot0's are another member's and must not be touched.
    fs::write(site.root().join("slot1/notes"), b"in the slot").expect("a file");
    fs::write(dir_of("auth", "slot1").join("env"), b"API_KEY=canary").expect("credentials");
    fs::create_dir_all(dir_of("auth", "slot1").join("claude/sessions")).expect("a tree");
    fs::write(
        dir_of("auth", "slot1").join("claude/sessions/token"),
        b"login",
    )
    .expect("a login");
    fs::create_dir_all(dir_of("cache", "slot1").join("cargo/registry")).expect("a cache");
    std::os::unix::fs::symlink(&outside, dir_of("cache", "slot1").join("escape"))
        .expect("a link out of the cache");
    fs::create_dir(dir_of("skills", "slot1").join("my-skill")).expect("a skill");
    fs::write(
        dir_of("skills", "slot1").join("my-skill/SKILL.md"),
        b"unreviewed",
    )
    .expect("a skill file");
    fs::write(dir_of("auth", "slot0").join("env"), b"OTHER=member").expect("another member's");

    // The program: the real subcommands on the mounts' sources.
    site.backend.set_program(|spec: &ContainerSpec| {
        let command = spec.cmd.first()?.clone();
        let source_at = |target: &str| {
            spec.mounts
                .iter()
                .find(|mount| mount.target == target)
                .map(|mount| PathBuf::from(&mount.source))
        };
        let named: Vec<MemberDir> = spec
            .cmd
            .iter()
            .skip_while(|arg| *arg != "--member-dirs")
            .nth(1)
            .map(|names| {
                names
                    .split(',')
                    .map(|name| {
                        MemberDir::ALL
                            .into_iter()
                            .find(|dir| dir.name() == name)
                            .expect("a member directory's name")
                    })
                    .collect()
            })
            .unwrap_or_default();
        let or_target =
            |dir: MemberDir| source_at(dir.target()).unwrap_or_else(|| PathBuf::from(dir.target()));
        let args = SlotArgs {
            workspace_dir: source_at(WORKSPACE_TARGET)?,
            report: source_at(WIPE_REPORT_TARGET)?,
            member: MemberDirArgs {
                member_dirs: named,
                auth_dir: or_target(MemberDir::Auth),
                cache_dir: or_target(MemberDir::Cache),
                member_skills_dir: or_target(MemberDir::MemberSkills),
            },
        };
        let code = if command == "check-slot" {
            crate::wipe::check_main(&args)
        } else {
            crate::wipe::wipe_main(&args)
        };
        Some(i64::from(code != std::process::ExitCode::SUCCESS))
    });
    let runner = site.workspace_runner(extras).await;
    let listed = |dir: PathBuf| -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };

    // Free, by its marker, but never wiped: it is not handed on.
    let refused = runner
        .reserve("slot1", &reserve_for(did(3), 1))
        .await
        .expect_err("the slot and its directories hold the first member's data");
    assert_mismatch(&refused, "not_empty");
    fs::remove_file(site.root().join("slot1/notes")).expect("empty the slot alone");
    let refused = runner
        .reserve("slot1", &reserve_for(did(3), 1))
        .await
        .expect_err("the slot is empty; its member directories are not");
    assert_mismatch(&refused, "not_empty");
    assert_eq!(site.marker_bytes("slot1"), None, "no marker was written");

    // The authorised wipe (here, of a quarantined slot).
    fs::write(site.root().join("slot1/notes"), b"in the slot").expect("a file");
    let wiped = runner.wipe("slot1", &QUARANTINED).await.expect("wiped");
    // notes; env, claude, sessions, token; cargo, registry, escape;
    // my-skill, SKILL.md.
    assert_eq!(wiped.entries_removed, 10, "the slot's and the directories'");
    for kind in ["auth", "cache", "skills"] {
        let dir = dir_of(kind, "slot1");
        assert!(dir.is_dir(), "{kind}: the directory is kept");
        assert!(listed(dir.clone()).is_empty(), "{kind}: and is empty");
        assert_eq!(
            fs::metadata(&dir).expect("metadata").permissions().mode() & 0o7777,
            0o700,
            "{kind}: with its mode"
        );
    }
    assert!(listed(site.root().join("slot1")).is_empty(), "the slot too");
    assert_eq!(
        listed(outside.clone()),
        ["kept"],
        "the link out of the cache was removed, not followed"
    );
    assert_eq!(
        listed(dir_of("auth", "slot0")),
        ["env"],
        "another slot's directory was never touched"
    );
    assert_eq!(site.marker_bytes("slot1"), None, "the slot is free");

    // Now it can go to the next member.
    runner
        .reserve("slot1", &reserve_for(did(3), 1))
        .await
        .expect("reserved for the next member");
    assert_eq!(
        site.marker("slot1").expect("a marker").identity(),
        Some(SlotMarker {
            owner: did(3),
            generation: 1
        }),
        "theirs"
    );
}

// ---------------------------------------------------------------------
// D17: project mounts (docs/expectations/project-mounts.md)
// ---------------------------------------------------------------------

/// A project mounts file for these tests: `entries` are
/// `(member, source, destination or "", mode or "")`.
/// One entry of a test file: `(member, source, destination or "", mode or "")`.
type TestEntry<'a> = (DidNostr, &'a str, &'a str, &'a str);

fn project_file(entries: &[TestEntry<'_>]) -> ProjectMounts {
    use std::fmt::Write as _;
    let mut text = String::from("version = 1\n");
    for (member, source, destination, mode) in entries {
        let _ = write!(
            text,
            "[[mount]]\nmember = \"{member}\"\nsource = \"{source}\"\n"
        );
        if !destination.is_empty() {
            let _ = writeln!(text, "destination = \"{destination}\"");
        }
        if !mode.is_empty() {
            let _ = writeln!(text, "mode = \"{mode}\"");
        }
    }
    ProjectMounts::parse(&text, "test.toml", &[]).expect("a valid project mounts file")
}

fn ensure_for(owner: DidNostr, slot: &str) -> WorkspaceEnsureRequest {
    WorkspaceEnsureRequest {
        owner,
        generation: 1,
        slot: slot.to_owned(),
    }
}

/// The workspace specs created so far for `owner`, oldest first.
fn workspace_specs_of(site: &Site, owner: DidNostr) -> Vec<ContainerSpec> {
    site.backend
        .created_specs()
        .into_iter()
        .filter(|spec| {
            spec.labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE)
                && spec.labels.get(LABEL_OWNER) == Some(&owner.to_hex())
        })
        .collect()
}

/// The project binds of a spec: those with the project bind options.
fn project_binds(spec: &ContainerSpec) -> Vec<BindMount> {
    spec.mounts
        .iter()
        .filter(|mount| mount.options == BindOptions::PrivateNonRecursive)
        .cloned()
        .collect()
}

fn project_bind(source: &str, target: &str, mode: ProjectMode) -> BindMount {
    BindMount {
        source: source.to_owned(),
        target: target.to_owned(),
        read_only: mode == ProjectMode::ReadOnly,
        options: BindOptions::PrivateNonRecursive,
    }
}

/// PM1: without a project mounts file, a workspace and a job are created
/// as before: no mount carries bind options and the workspace has the slot
/// alone.
#[tokio::test]
async fn pm1_without_a_file_every_container_is_created_as_before() {
    let site = Site::new();
    let runner = site.workspace_runner(WorkspaceExtras::default()).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("the workspace starts");
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("a job");
    let specs = site.backend.created_specs();
    // The workspace, the job, and the check that confirmed the job's slot.
    assert_eq!(specs.len(), 3, "{specs:?}");
    for spec in &specs {
        assert!(
            spec.mounts
                .iter()
                .all(|m| m.options == BindOptions::Default),
            "{}: {:?}",
            spec.name,
            spec.mounts
        );
    }
    let workspace = workspace_specs_of(&site, did(2));
    let targets: Vec<&str> = workspace[0]
        .mounts
        .iter()
        .map(|m| m.target.as_str())
        .collect();
    assert_eq!(targets, ["/workspace"], "the slot alone");
}

/// PM12: a member's workspace gets each of that member's entries after the
/// fixed mounts, at its destination, read-only unless it says rw.
#[tokio::test]
async fn pm12_a_members_workspace_gets_its_entries_after_the_fixed_mounts() {
    let site = Site::new();
    let extras = WorkspaceExtras {
        cache_root: Some("/srv/stratum/cache".to_owned()),
        ..WorkspaceExtras::default()
    };
    let projects = project_file(&[
        (did(2), "/srv/projects/example", "", ""),
        (did(2), "/srv/projects/tools", "/mnt/tools", "rw"),
        (did(2), "/home/alice/notes", "", "ro"),
    ]);
    let runner = site.workspace_runner_with(extras, projects).await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("the workspace starts");
    let spec = &workspace_specs_of(&site, did(2))[0];
    let targets: Vec<&str> = spec.mounts.iter().map(|m| m.target.as_str()).collect();
    assert_eq!(
        targets,
        [
            "/workspace",
            "/cache",
            "/srv/projects/example",
            "/mnt/tools",
            "/home/alice/notes"
        ],
        "the fixed mounts, then the entries in file order"
    );
    assert_eq!(
        project_binds(spec),
        [
            project_bind(
                "/srv/projects/example",
                "/srv/projects/example",
                ProjectMode::ReadOnly
            ),
            project_bind("/srv/projects/tools", "/mnt/tools", ProjectMode::ReadWrite),
            project_bind(
                "/home/alice/notes",
                "/home/alice/notes",
                ProjectMode::ReadOnly
            ),
        ]
    );
}

/// PM14: another member's workspace gets none of a member's entries, and a
/// slot handed to a new member brings that member's entries only.
#[tokio::test]
async fn pm14_entries_follow_the_member_not_the_slot() {
    let site = Site::new();
    let projects = project_file(&[
        (did(2), "/srv/projects/example", "", "rw"),
        (did(3), "/srv/projects/other", "", ""),
    ]);
    let runner = site
        .workspace_runner_with(WorkspaceExtras::default(), projects)
        .await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    site.plant_marker(&marker_for("slot1", did(4), 1));
    runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("the first member's workspace");
    runner
        .ensure_workspace(&ensure_for(did(4), "slot1"))
        .await
        .expect("a member with no entry");
    assert_eq!(
        project_binds(&workspace_specs_of(&site, did(2))[0]),
        [project_bind(
            "/srv/projects/example",
            "/srv/projects/example",
            ProjectMode::ReadWrite
        )]
    );
    assert!(
        project_binds(&workspace_specs_of(&site, did(4))[0]).is_empty(),
        "a member with no entry gets none"
    );

    // slot0 is handed to the third member (the marker names them now).
    site.plant_marker(&marker_for("slot0", did(3), 1));
    runner
        .ensure_workspace(&ensure_for(did(3), "slot0"))
        .await
        .expect("the new member's workspace on the same slot");
    assert_eq!(
        project_binds(&workspace_specs_of(&site, did(3))[0]),
        [project_bind(
            "/srv/projects/other",
            "/srv/projects/other",
            ProjectMode::ReadOnly
        )],
        "the new member's own entry, and not the slot's previous member's"
    );
}

/// PM15: no job (of the same member, on the same slot) and no wipe or check
/// container carries an entry's source or destination.
#[tokio::test]
async fn pm15_no_job_wipe_or_check_container_gets_a_project_mount() {
    let site = Site::new();
    let projects = project_file(&[
        (did(2), "/srv/projects/example", "", "rw"),
        (did(2), "/srv/projects/tools", "/mnt/tools", ""),
    ]);
    let runner = site
        .workspace_runner_with(WorkspaceExtras::default(), projects)
        .await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("the workspace starts");
    for mode in [WorkspaceMode::Write, WorkspaceMode::Read] {
        let job_lease = if mode == WorkspaceMode::Write {
            lease(1)
        } else {
            lease(2)
        };
        runner
            .create(create_with(did(2), job_lease, "slot0", mode))
            .await
            .expect("a job of the same member on the same slot");
    }
    runner
        .create(request(did(2), lease(3)))
        .await
        .expect("a job without a slot");
    // A wipe of the unmarked slot1, then a check (a reserve of it).
    runner
        .wipe("slot1", &QUARANTINED)
        .await
        .expect("slot1 is wiped");
    runner
        .reserve("slot1", &reserve_for(did(3), 1))
        .await
        .expect("slot1 is reserved");

    let specs = site.backend.created_specs();
    let roles: Vec<String> = specs
        .iter()
        .map(|spec| spec.labels.get(LABEL_ROLE).cloned().unwrap_or_default())
        .collect();
    assert!(roles.iter().any(|r| r == "check"), "a check ran: {roles:?}");
    assert!(roles.iter().any(|r| r == "wipe"), "a wipe ran: {roles:?}");
    assert_eq!(
        roles.iter().filter(|r| r.is_empty()).count(),
        3,
        "three jobs: {roles:?}"
    );
    for spec in &specs {
        if spec.labels.get(LABEL_ROLE).map(String::as_str) == Some(ROLE_WORKSPACE) {
            continue;
        }
        for mount in &spec.mounts {
            assert!(
                mount.options == BindOptions::Default
                    && !mount.source.starts_with("/srv/projects")
                    && mount.target != "/srv/projects/example"
                    && mount.target != "/mnt/tools",
                "{} carries a project mount: {mount:?}",
                spec.name
            );
        }
    }
}

/// PM16: ensure reuses a running workspace whose mounts are the fixed and
/// configured list.
#[tokio::test]
async fn pm16_an_unchanged_configuration_reuses_the_running_workspace() {
    let site = Site::new();
    let projects = project_file(&[(did(2), "/srv/projects/example", "", "rw")]);
    let runner = site
        .workspace_runner_with(WorkspaceExtras::default(), projects)
        .await;
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let first = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    assert!(!first.reused);
    let again = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("reused");
    assert!(again.reused, "{again:?}");
    assert_eq!(again.container_id, first.container_id);
    assert_eq!(workspace_specs_of(&site, did(2)).len(), 1, "one create");
}

/// PM17: a configuration changed since the workspace was made (an entry
/// added, removed, its mode or its destination changed) recreates it on
/// the next ensure, with the current list. It is never reused.
#[tokio::test]
async fn pm17_a_changed_configuration_recreates_the_workspace() {
    let before = [(did(2), "/srv/projects/example", "", "ro")];
    let cases: [(&str, Vec<TestEntry<'_>>); 6] = [
        (
            "an entry added",
            vec![before[0], (did(2), "/srv/projects/tools", "", "")],
        ),
        ("the entry removed", vec![]),
        (
            "its mode changed",
            vec![(did(2), "/srv/projects/example", "", "rw")],
        ),
        (
            "its mode narrowed from rw to ro (the start runs with rw below)",
            vec![(did(2), "/srv/projects/example", "", "ro")],
        ),
        (
            "its destination changed",
            vec![(did(2), "/srv/projects/example", "/mnt/example", "ro")],
        ),
        (
            "its source changed",
            vec![(
                did(2),
                "/srv/projects/example2",
                "/srv/projects/example",
                "ro",
            )],
        ),
    ];
    let wide = [(did(2), "/srv/projects/example", "", "rw")];
    for (what, after) in cases {
        let site = Site::new();
        site.plant_marker(&marker_for("slot0", did(2), 1));
        let start: &[TestEntry<'_>] = if what.contains("narrowed") {
            &wide
        } else {
            &before
        };
        let old = site
            .workspace_runner_with(WorkspaceExtras::default(), project_file(start))
            .await;
        let first = old
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("starts");
        // The runner restarted with the changed file, on the same daemon.
        let new = site
            .workspace_runner_with(WorkspaceExtras::default(), project_file(&after))
            .await;
        let again = new
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("recreated");
        assert!(!again.reused, "{what}: never reused");
        assert_ne!(again.container_id, first.container_id, "{what}: a new one");
        let specs = workspace_specs_of(&site, did(2));
        assert_eq!(specs.len(), 2, "{what}: created again");
        let want: Vec<BindMount> = project_file(&after).bind_mounts(&did(2));
        assert_eq!(project_binds(&specs[1]), want, "{what}: the current list");
        assert!(
            force_removed(&site, &first.container_id),
            "{what}: the old worker was removed, by force"
        );
        assert_eq!(site.backend.container_count(), 1, "{what}: one worker left");
        // And the new one is now reused.
        let third = new
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("reused");
        assert!(third.reused, "{what}: reused once current");
    }
}

/// Finding 8.1: a workspace worker whose limits the daemon did not apply
/// is not kept. The limit files are read back after the start, as a job's
/// are, and a worker that reads wrong is removed and refused.
#[tokio::test]
async fn a_workspace_worker_whose_limits_were_not_applied_is_removed_and_refused() {
    for mode in [LimitsMode::Withhold, LimitsMode::SwapUnlimited] {
        let site = Site::new();
        site.plant_marker(&marker_for("slot0", did(2), 1));
        site.backend.set_limits(mode);
        let runner = site.workspace_runner(WorkspaceExtras::default()).await;
        let refused = runner
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect_err("limits not applied");
        assert_eq!(refused.field, Some("limits"), "{mode:?}: {refused:?}");
        assert_eq!(site.backend.container_count(), 0, "{mode:?}: none left");
        assert!(
            site.backend
                .calls()
                .iter()
                .any(|call| matches!(call, crate::fake::FakeCall::ForceRemove(_))),
            "{mode:?}: removed by force"
        );
    }
}

/// Issue #74: an existing worker is read back at every ensure. A read that
/// succeeds and differs recreates it; a read that fails keeps it, as it says
/// nothing about the limits; a matching read reuses it.
#[tokio::test]
async fn an_existing_workers_limits_are_read_back_and_only_a_mismatch_recreates_it() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let runner = site.workspace_runner(WorkspaceExtras::default()).await;
    let first = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let id = crate::backend::ContainerId::parse(&first.container_id).expect("a full id");

    let same = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("reused");
    assert!(same.reused, "limits that read back as asked reuse it");

    // The files cannot be read: the worker, and its sessions, are kept.
    site.backend.set_cgroup_mode(&id, LimitsMode::Withhold);
    let kept = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("a read error does not refuse the attach");
    assert!(kept.reused, "a read error keeps the worker");
    assert_eq!(kept.container_id, first.container_id);
    assert!(
        !force_removed(&site, &first.container_id),
        "a read error never removes the worker"
    );
    assert_eq!(site.backend.container_count(), 1);

    // The files read and differ: the worker is recreated, once.
    site.backend.set_cgroup_mode(&id, LimitsMode::SwapUnlimited);
    let replaced = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("recreated");
    assert!(!replaced.reused, "a mismatch recreates the worker");
    assert_ne!(replaced.container_id, first.container_id);
    assert!(force_removed(&site, &first.container_id));
    assert_eq!(site.backend.container_count(), 1);
    let again = runner
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("reused");
    assert!(
        again.reused,
        "the new worker's limits read back and it is reused"
    );
}

/// Finding 8.2: a running worker made from another image, or under other
/// limits than the configuration gives now, is replaced, not reused.
#[tokio::test]
async fn a_workspace_worker_of_another_image_or_other_limits_is_replaced() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    site.backend.add_image(&image(2), &[]);
    let old = site.workspace_runner(WorkspaceExtras::default()).await;
    let first = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let same = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("reused");
    assert!(same.reused, "an unchanged configuration reuses it");

    // The operator names another image.
    let newer = site
        .workspace_runner_of_image(
            WorkspaceExtras::default(),
            ProjectMounts::default(),
            image(2),
        )
        .await;
    let second = newer
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("replaced");
    assert!(!second.reused, "another image: never reused");
    assert_ne!(second.container_id, first.container_id);
    assert!(
        force_removed(&site, &first.container_id),
        "the old one went"
    );

    // The operator tightens a limit.
    let mut tighter = WorkspaceExtras::default();
    tighter.sizing.memory_bytes /= 2;
    let tight = site
        .workspace_runner_of_image(tighter, ProjectMounts::default(), image(2))
        .await;
    let third = tight
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("replaced again");
    assert!(!third.reused, "other limits: never reused");
    assert_ne!(third.container_id, second.container_id);
    assert_eq!(site.backend.container_count(), 1, "one worker left");
}

/// Finding 8 (alpha.23): a worker is reused only while its `/tmp` size, its
/// home size and its open-file limit are the ones the configuration gives
/// now. Each is changed alone; an unchanged configuration still reuses it.
#[tokio::test]
async fn a_workspace_worker_is_replaced_when_only_its_tmp_home_or_nofile_changed() {
    type Change = fn(&mut WorkspaceExtras);
    let variants: [(&str, Change); 4] = [
        ("tmp size", |e| e.sizing.tmp_bytes /= 2),
        ("home size", |e| e.sizing.home_bytes /= 2),
        ("nofile lowered", |e| e.sizing.nofile = Some(2048)),
        ("nofile set from none", |e| e.sizing.nofile = Some(2048)),
    ];
    for (what, change) in variants {
        let site = Site::new();
        site.plant_marker(&marker_for("slot0", did(2), 1));
        site.backend.add_image(&image(2), &[]);
        let mut base = WorkspaceExtras::default();
        if what == "nofile lowered" {
            base.sizing.nofile = Some(4096);
        }
        let old = site.workspace_runner(base.clone()).await;
        let first = old
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("starts");
        // The same configuration, new runner: kept, not recreated.
        let unchanged = site.workspace_runner(base.clone()).await;
        let kept = unchanged
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("kept");
        assert!(kept.reused, "{what}: unchanged configuration is reused");
        assert_eq!(kept.container_id, first.container_id, "{what}");

        let mut altered = base;
        change(&mut altered);
        let new = site.workspace_runner(altered).await;
        let second = new
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("replaced");
        assert!(!second.reused, "{what}: never reused");
        assert_ne!(second.container_id, first.container_id, "{what}");
        assert!(
            force_removed(&site, &first.container_id),
            "{what}: the old one went"
        );
        assert_eq!(site.backend.container_count(), 1, "{what}: one left");
    }
}

/// PM18: attaching to a workspace whose mounts differ from the current list
/// is refused, 409 `workspace_unavailable`, field `mounts`, and no exec is
/// made.
#[tokio::test]
async fn pm18_attach_refuses_a_workspace_whose_mounts_differ() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "ro")]),
        )
        .await;
    old.ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let args = attach_args(did(2), "slot0");
    // The same attach through the runner that made it is not refused for
    // its mounts: the fake daemon opens the exec.
    old.open_workspace_pty(&args)
        .await
        .expect("the runner that made it attaches");
    let execs_before = exec_calls(&site);
    assert_eq!(execs_before, 1, "the one attach made one exec");

    let new = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    let Err(refusal) = new.open_workspace_pty(&args).await else {
        panic!("attach to a workspace with other mounts must be refused");
    };
    assert_refused(&refusal, 409, "workspace_unavailable", Some("mounts"));
    assert_eq!(exec_calls(&site), execs_before, "no exec is made");
}

fn attach_args(owner: DidNostr, slot: &str) -> crate::workspaces::WorkspaceAttachArgs {
    crate::workspaces::WorkspaceAttachArgs {
        owner,
        generation: 1,
        slot: slot.to_owned(),
        session: "main".to_owned(),
        cols: 80,
        rows: 24,
    }
}

fn exec_calls(site: &Site) -> usize {
    site.backend
        .calls()
        .iter()
        .filter(|call| matches!(call, crate::fake::FakeCall::Exec(_)))
        .count()
}

/// Whether the runner asked the daemon to remove the container `id`, with
/// or without force.
fn removed(site: &Site, id: &str) -> bool {
    site.backend.calls().iter().any(|call| {
        matches!(
            call,
            crate::fake::FakeCall::Remove(found) | crate::fake::FakeCall::ForceRemove(found)
                if found.as_str() == id
        )
    })
}

/// Whether the runner force-removed the container `id`.
fn force_removed(site: &Site, id: &str) -> bool {
    site.backend.calls().iter().any(
        |call| matches!(call, crate::fake::FakeCall::ForceRemove(found) if found.as_str() == id),
    )
}

/// PM25: at start, a worker whose project binds differ from what the
/// current file gives its owner is force-removed before anyone attaches:
/// an entry removed, narrowed from rw to ro, moved to another member or
/// given another destination, or another entry added. A worker whose
/// project binds match is left and later reused.
#[tokio::test]
async fn pm25_start_removes_workers_whose_project_binds_are_no_longer_granted() {
    let wide = [(did(2), "/srv/projects/example", "", "rw")];
    let cases: [(&str, Vec<TestEntry<'_>>); 5] = [
        ("the entry removed", vec![]),
        (
            "narrowed from rw to ro",
            vec![(did(2), "/srv/projects/example", "", "ro")],
        ),
        (
            "moved to another member",
            vec![(did(3), "/srv/projects/example", "", "rw")],
        ),
        (
            "another entry added",
            vec![wide[0], (did(2), "/srv/projects/tools", "", "")],
        ),
        (
            "given another destination",
            vec![(did(2), "/srv/projects/example", "/mnt/example", "rw")],
        ),
    ];
    for (what, after) in cases {
        let site = Site::new();
        site.plant_marker(&marker_for("slot0", did(2), 1));
        site.plant_marker(&marker_for("slot1", did(4), 1));
        let old = site
            .workspace_runner_with(WorkspaceExtras::default(), project_file(&wide))
            .await;
        let stale = old
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect("starts");
        // A member with no entry: no project bind, nothing to revoke.
        let plain = old
            .ensure_workspace(&ensure_for(did(4), "slot1"))
            .await
            .expect("starts");

        let new = site
            .workspace_runner_with(WorkspaceExtras::default(), project_file(&after))
            .await;
        let swept = new.remove_stale_workspaces().await.expect("the sweep runs");
        assert_eq!(swept.removed, 1, "{what}: one worker removed");
        assert!(swept.held.is_empty(), "{what}: {swept:?}");
        assert!(
            force_removed(&site, &stale.container_id),
            "{what}: removed with force, whatever its state"
        );
        assert!(
            !removed(&site, &plain.container_id),
            "{what}: the other left"
        );
        assert_eq!(site.backend.container_count(), 1, "{what}");
    }
}

/// PM25's negative control: the same file at the next start removes
/// nothing, and the worker is then reused.
#[tokio::test]
async fn pm25_an_unchanged_file_removes_nothing_at_start() {
    let entries = [
        (did(2), "/srv/projects/example", "", "rw"),
        (did(2), "/srv/projects/tools", "/mnt/tools", "ro"),
    ];
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let extras = WorkspaceExtras {
        cache_root: Some("/srv/stratum/cache".to_owned()),
        ..WorkspaceExtras::default()
    };
    let old = site
        .workspace_runner_with(extras.clone(), project_file(&entries))
        .await;
    let first = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let new = site
        .workspace_runner_with(extras, project_file(&entries))
        .await;
    let before = site.backend.calls().len();
    assert_eq!(
        new.remove_stale_workspaces().await.expect("sweeps"),
        crate::workspaces::SweepOutcome::default()
    );
    let calls = site.backend.calls().split_off(before);
    assert!(
        !calls.iter().any(|call| matches!(
            call,
            crate::fake::FakeCall::Kill(_)
                | crate::fake::FakeCall::Remove(_)
                | crate::fake::FakeCall::ForceRemove(_)
        )),
        "{calls:?}"
    );
    let again = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("reused");
    assert!(again.reused, "{again:?}");
    assert_eq!(again.container_id, first.container_id);
}

/// PM25: a worker with no readable owner keeps no project bind, so it is
/// removed.
#[tokio::test]
async fn pm25_a_worker_with_an_unreadable_owner_is_removed() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let entries = [(did(2), "/srv/projects/example", "", "rw")];
    let old = site
        .workspace_runner_with(WorkspaceExtras::default(), project_file(&entries))
        .await;
    old.ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    // A copy of the worker with its owner label spoilt, under another name.
    let mut spec = workspace_specs_of(&site, did(2))[0].clone();
    spec.name.push_str("-copy");
    spec.labels
        .insert(LABEL_OWNER.to_owned(), "not-a-key".to_owned());
    let copy = site.backend.adopt(spec, ContainerState::Running);

    let same = site
        .workspace_runner_with(WorkspaceExtras::default(), project_file(&entries))
        .await;
    let swept = same.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.removed, 1, "only the copy: its owner is unreadable");
    assert!(removed(&site, copy.as_str()));
}

/// PM25: a stale worker whose kill fails is still removed: the removal is
/// forced, so it does not depend on the kill.
#[tokio::test]
async fn pm25_a_stale_worker_whose_kill_fails_is_still_removed() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    let stale = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    site.backend.refuse_kills();
    let new = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    let swept = new
        .remove_stale_workspaces()
        .await
        .expect("a failed kill does not stop the start");
    assert_eq!(swept.removed, 1, "{swept:?}");
    assert!(force_removed(&site, &stale.container_id));
    assert_eq!(site.backend.container_count(), 0);
}

/// PM32: a stale worker the daemon will not remove, even by force, does
/// not stop the start. It is logged as an error naming it, its owner alone
/// is refused ensure and attach while it stays, every other member is
/// served, and the owner's next ensure tries the removal again.
#[tokio::test]
async fn pm32_a_worker_that_will_not_be_removed_holds_only_its_owner() {
    capture_logs();
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    site.plant_marker(&marker_for("slot1", did(4), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    let stale = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let plain = old
        .ensure_workspace(&ensure_for(did(4), "slot1"))
        .await
        .expect("starts");
    let stale_name = workspace_specs_of(&site, did(2))[0].name.clone();

    site.backend.refuse_removals();
    let new = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    let swept = new
        .remove_stale_workspaces()
        .await
        .expect("one stuck worker does not stop the start");
    assert_eq!(swept.removed, 0);
    assert_eq!(swept.held, std::slice::from_ref(&stale_name));
    assert!(force_removed(&site, &stale.container_id), "forced first");
    // One line: at error level, naming this worker, saying why. The log
    // is shared by every test in the binary, so the three must meet on
    // one line.
    let logged = logs();
    assert!(
        logged.lines().any(|line| line.contains("ERROR")
            && line.contains(&stale_name)
            && line.contains("could not be removed")),
        "an error naming the worker: {logged}"
    );

    // Its owner is refused, both ways, and no worker is created for it.
    let creates = site.backend.created_specs().len();
    let refusal = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect_err("the held owner's ensure is refused");
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
    let Err(refusal) = new.open_workspace_pty(&attach_args(did(2), "slot0")).await else {
        panic!("the held owner's attach is refused");
    };
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
    assert_eq!(
        site.backend.created_specs().len(),
        creates,
        "nothing created"
    );
    assert_eq!(exec_calls(&site), 0, "no exec");

    // Every other member is served.
    let other = new
        .ensure_workspace(&ensure_for(did(4), "slot1"))
        .await
        .expect("another member is served");
    assert!(other.reused);
    assert_eq!(other.container_id, plain.container_id);
    new.open_workspace_pty(&attach_args(did(4), "slot1"))
        .await
        .expect("another member attaches");

    // Once the daemon removes it, the owner's next ensure clears the hold
    // and starts a current worker.
    site.backend.allow_removals();
    let again = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("served once the worker is gone");
    assert!(!again.reused);
    assert_ne!(again.container_id, stale.container_id);
    assert!(site.backend.state_of(&stale_name).is_some(), "the new one");
    assert_eq!(
        workspace_specs_of(&site, did(2)).last().map(project_binds),
        Some(Vec::new()),
        "with no project mount"
    );
}

/// A stale worker of `did(2)` on slot0, made by a runner whose file gave
/// it an `rw` entry, and a runner with no file over the same site, with
/// removals refused. The new runner has not swept.
async fn stuck_stale_worker(
    site: &Site,
) -> (
    stratum_work_wire::runner::WorkspaceEnsured,
    String,
    TestRunner,
) {
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    let stale = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let name = workspace_specs_of(site, did(2))[0].name.clone();
    site.backend.refuse_removals();
    let new = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    (stale, name, new)
}

/// PM36: the ensure replace path removes a worker of another configuration
/// by force; one the daemon will not remove holds its owner as PM32 does
/// (409 `workspace_unavailable`, field `container`, nothing created), and
/// the next ensure retries.
#[tokio::test]
async fn pm36_the_ensure_replace_path_forces_the_removal_and_holds_on_failure() {
    let site = Site::new();
    let (stale, _name, new) = stuck_stale_worker(&site).await;
    let workers = workspace_specs_of(&site, did(2)).len();
    let refusal = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect_err("the worker stays, so the ensure is refused");
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
    assert!(
        force_removed(&site, &stale.container_id),
        "removed by force"
    );
    assert_eq!(
        workspace_specs_of(&site, did(2)).len(),
        workers,
        "no worker created (the daemon view probe is not one)"
    );
    let again = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect_err("still held");
    assert_refused(&again, 409, "workspace_unavailable", Some("container"));

    site.backend.allow_removals();
    let served = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("served once the worker is gone");
    assert!(!served.reused);
}

/// PM26 with PM32: an attach refused for its mounts whose removal fails
/// holds the owner; the next attach and ensure are refused for the held
/// worker until it is gone.
#[tokio::test]
async fn pm32_the_attach_path_holds_when_the_removal_fails() {
    let site = Site::new();
    let (stale, _name, new) = stuck_stale_worker(&site).await;
    let Err(first) = new.open_workspace_pty(&attach_args(did(2), "slot0")).await else {
        panic!("the attach is refused for its mounts");
    };
    assert_refused(&first, 409, "workspace_unavailable", Some("mounts"));
    assert!(force_removed(&site, &stale.container_id));
    let Err(next) = new.open_workspace_pty(&attach_args(did(2), "slot0")).await else {
        panic!("the next attach is refused for the held worker");
    };
    assert_refused(&next, 409, "workspace_unavailable", Some("container"));
    let refusal = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect_err("held");
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
    assert_eq!(exec_calls(&site), 0, "no exec");
}

/// PM32: a held worker of generation 1 blocks an ensure for generation 2,
/// whose worker would have another name; once it is gone, generation 2 is
/// served.
#[tokio::test]
async fn pm32_a_held_worker_blocks_a_new_generation() {
    let site = Site::new();
    let (_stale, name, new) = stuck_stale_worker(&site).await;
    let swept = new.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.held, std::slice::from_ref(&name));
    site.plant_marker(&marker_for("slot0", did(2), 2));
    let next = WorkspaceEnsureRequest {
        owner: did(2),
        generation: 2,
        slot: "slot0".to_owned(),
    };
    let creates = site.backend.created_specs().len();
    let refusal = new
        .ensure_workspace(&next)
        .await
        .expect_err("generation 2 is held by generation 1's worker");
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
    assert_eq!(
        site.backend.created_specs().len(),
        creates,
        "nothing created"
    );

    site.backend.allow_removals();
    let served = new.ensure_workspace(&next).await.expect("served");
    assert!(!served.reused);
    assert!(
        site.backend.state_of(&name).is_none(),
        "generation 1 is gone"
    );
}

/// PM32 across a restart: the hold is not stored, so a fresh runner's
/// sweep finds the worker again and holds its owner again.
#[tokio::test]
async fn pm32_a_restarted_runner_holds_the_owner_again() {
    let site = Site::new();
    let (_stale, name, first) = stuck_stale_worker(&site).await;
    let swept = first.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.held, std::slice::from_ref(&name));
    drop(first);

    let restarted = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    let swept = restarted.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.held, std::slice::from_ref(&name), "held again");
    // An attach, not an ensure: an unheld attach would be refused for its
    // mounts (PM18), and an unheld ensure would hold at its replace path
    // (PM36), so only the attach shows the sweep itself held the owner.
    let Err(refusal) = restarted
        .open_workspace_pty(&attach_args(did(2), "slot0"))
        .await
    else {
        panic!("held");
    };
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
}

/// PM33: the sweep acts only on this node's workspace workers. Even when
/// the daemon ignores the label filter, a job container and another
/// node's workspace worker, both holding binds the file does not grant,
/// are left alone.
#[tokio::test]
async fn pm33_the_sweep_leaves_jobs_and_other_nodes_alone() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    old.ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let base = workspace_specs_of(&site, did(2))[0].clone();
    let mut job = base.clone();
    job.name.push_str("-job");
    job.labels.insert(LABEL_ROLE.to_owned(), "job".to_owned());
    let job = site.backend.adopt(job, ContainerState::Running);
    let mut theirs = base.clone();
    theirs.name.push_str("-theirs");
    theirs.labels.insert(
        stratum_work_wire::runner::LABEL_NODE.to_owned(),
        did(3).to_string(),
    );
    let theirs = site.backend.adopt(theirs, ContainerState::Running);

    site.backend.ignore_label_filter();
    let new = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    let swept = new.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.removed, 1, "only this node's worker: {swept:?}");
    assert!(!removed(&site, job.as_str()), "the job is left");
    assert!(!removed(&site, theirs.as_str()), "the other node's is left");
    assert_eq!(site.backend.container_count(), 2);
}

/// PM34: a container that will not inspect never stops the start. The
/// daemon is asked only for this node's workspace workers, so a job that
/// will not inspect is never looked at; a workspace worker that will not
/// inspect cannot be shown to hold only what the file grants, so it is
/// force-removed, and its owner is held if that fails (PM32).
#[tokio::test]
async fn pm34_a_container_that_will_not_inspect_does_not_stop_the_start() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    site.plant_marker(&marker_for("slot1", did(4), 1));
    let entries = [(did(2), "/srv/projects/example", "", "rw")];
    let old = site
        .workspace_runner_with(WorkspaceExtras::default(), project_file(&entries))
        .await;
    let current = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let mut job = workspace_specs_of(&site, did(2))[0].clone();
    job.name.push_str("-job");
    job.labels.insert(LABEL_ROLE.to_owned(), "job".to_owned());
    let job = site.backend.adopt(job, ContainerState::Running);
    site.backend.spoil_inspect(&job);

    // No file, no stale worker but a job that will not inspect: the start
    // goes on and removes nothing. The same file: nothing removed.
    let none = site
        .workspace_runner_with(WorkspaceExtras::default(), project_file(&entries))
        .await;
    let swept = none
        .remove_stale_workspaces()
        .await
        .expect("a job that will not inspect does not stop the start");
    assert_eq!(swept, crate::workspaces::SweepOutcome::default());
    assert!(!removed(&site, job.as_str()));
    assert!(!removed(&site, &current.container_id));

    // A workspace worker that will not inspect is removed, as stale.
    let current_id = crate::backend::ContainerId::parse(&current.container_id).expect("an id");
    site.backend.spoil_inspect(&current_id);
    let swept = none.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.removed, 1, "{swept:?}");
    assert!(force_removed(&site, &current.container_id));
    assert!(!removed(&site, job.as_str()));

    // One that will not inspect nor be removed holds its owner only.
    let plain = old
        .ensure_workspace(&ensure_for(did(4), "slot1"))
        .await
        .expect("starts");
    let plain_id = crate::backend::ContainerId::parse(&plain.container_id).expect("an id");
    site.backend.spoil_inspect(&plain_id);
    site.backend.refuse_removals();
    let swept = none.remove_stale_workspaces().await.expect("sweeps");
    assert_eq!(swept.held.len(), 1, "{swept:?}");
    let refusal = none
        .ensure_workspace(&ensure_for(did(4), "slot1"))
        .await
        .expect_err("held");
    assert_refused(&refusal, 409, "workspace_unavailable", Some("container"));
}

/// PM35: when the daemon will not list this node's workspace workers at
/// all, the runner cannot tell whether one holds a revoked grant, so it
/// refuses to start, with or without a file, and says so: not as a daemon
/// that did not answer its info call.
#[tokio::test]
async fn pm35_a_list_the_daemon_will_not_answer_refuses_the_start() {
    let site = Site::new();
    let runner = site
        .workspace_runner_with(WorkspaceExtras::default(), ProjectMounts::default())
        .await;
    site.backend.go_down();
    let err = runner.remove_stale_workspaces().await.expect_err("refused");
    assert_eq!(err, StartError::WorkspaceListUnavailable, "{err}");
    assert!(err.to_string().contains("workspace workers"), "{err}");
}

/// PM26: an attach refused for its mounts also kills and removes the
/// worker; the next ensure creates a current one.
#[tokio::test]
async fn pm26_an_attach_refused_for_its_mounts_removes_the_worker() {
    let site = Site::new();
    site.plant_marker(&marker_for("slot0", did(2), 1));
    let old = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "rw")]),
        )
        .await;
    let stale = old
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("starts");
    let new = site
        .workspace_runner_with(
            WorkspaceExtras::default(),
            project_file(&[(did(2), "/srv/projects/example", "", "ro")]),
        )
        .await;
    let Err(refusal) = new.open_workspace_pty(&attach_args(did(2), "slot0")).await else {
        panic!("refused");
    };
    assert_refused(&refusal, 409, "workspace_unavailable", Some("mounts"));
    assert!(removed(&site, &stale.container_id), "the worker is removed");
    assert_eq!(site.backend.container_count(), 0);
    assert_eq!(exec_calls(&site), 0, "no exec");
    let again = new
        .ensure_workspace(&ensure_for(did(2), "slot0"))
        .await
        .expect("a current worker");
    assert!(!again.reused);
}

/// PM30: the runner asks the tenant daemon for its data root, which the
/// start then protects from every source.
#[tokio::test]
async fn pm30_the_runner_asks_the_daemon_for_its_data_root() {
    let site = Site::new();
    site.backend
        .set_data_root(Some("/srv/tenant/.local/share/docker".to_owned()));
    let runner = site.workspace_runner(WorkspaceExtras::default()).await;
    assert_eq!(
        runner.daemon_data_root().await.expect("answers"),
        Some("/srv/tenant/.local/share/docker".to_owned())
    );
    site.backend.set_data_root(None);
    assert_eq!(runner.daemon_data_root().await.expect("answers"), None);
    site.backend.go_down();
    assert!(matches!(
        runner.daemon_data_root().await,
        Err(StartError::DaemonUnavailable)
    ));
}

/// A per-slot credential, cache or skill directory the host never made is
/// named by its setting, for the worker's create and for a reserve's check
/// container alike, and the refusal carries no path. A missing memory
/// directory names the operator command that makes it.
#[tokio::test]
async fn missing_slot_dir_names_its_setting() {
    for (dir, root, setting, phrase) in [
        (
            MemberDir::Auth,
            AUTH_ROOT,
            "workspace_auth_root",
            "credential",
        ),
        (
            MemberDir::Cache,
            CACHE_ROOT,
            "workspace_cache_root",
            "cache",
        ),
        (
            MemberDir::MemberSkills,
            SKILLS_ROOT,
            "workspace_member_skills_root",
            "skill",
        ),
    ] {
        let site = Site::new();
        let runner = site.workspace_runner(all_roots()).await;
        site.backend.lack_host_path(&format!("{root}/slot0"));
        // The worker's create.
        site.plant_marker(&marker_for("slot0", did(2), 1));
        let refusal = runner
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect_err("the daemon has no such directory");
        assert_eq!(refusal.status, 409, "{dir:?}");
        assert_eq!(refusal.code, "mount_source_missing", "{dir:?}");
        assert_eq!(refusal.field, Some(setting));
        assert!(refusal.message.contains(phrase), "{}", refusal.message);
        assert!(refusal.message.contains("operator"), "{}", refusal.message);
        assert!(!refusal.message.contains(root), "no host path is shown");
        assert_eq!(site.backend.container_count(), 0, "{setting}: no worker");
        // The reserve's check container, on a slot with no marker.
        let site = Site::new();
        let runner = site.workspace_runner(all_roots()).await;
        site.backend.lack_host_path(&format!("{root}/slot0"));
        let refusal = runner
            .reserve("slot0", &reserve_for(did(2), 1))
            .await
            .expect_err("the check container cannot be made");
        assert_eq!(refusal.status, 409, "{dir:?}");
        assert_eq!(refusal.code, "mount_source_missing", "{dir:?}");
        assert_eq!(refusal.field, Some(setting));
        assert!(refusal.message.contains(phrase), "{}", refusal.message);
        assert!(!refusal.message.contains(root), "no host path is shown");
        assert_eq!(site.marker_bytes("slot0"), None, "{setting}: no marker");
    }
}

/// G41: a member the gateway does not list has no directory to mount. The
/// daemon refuses the create; the runner refuses the ensure with its own
/// code and a message that names the gateway, makes no worker (so none is
/// left to differ from the spec on the next ensure), and logs the cause.
/// The same shape for the memory directory.
#[tokio::test]
async fn g41_a_member_without_a_gateway_directory_is_refused_with_the_cause() {
    for (setting, dir, phrase) in [
        ("workspace_gateway_dir", "/srv/gw", "model gateway"),
        ("workspace_memory_dir", "/srv/mem", "shared memory"),
    ] {
        let named_command = setting != "workspace_memory_dir";
        let site = Site::new();
        let runner = site.workspace_runner_with_member_dirs().await;
        site.plant_marker(&marker_for("slot0", did(2), 1));
        site.backend
            .lack_host_path(&format!("{dir}/{}", did(2).to_hex()));
        let refusal = runner
            .ensure_workspace(&ensure_for(did(2), "slot0"))
            .await
            .expect_err("the daemon has no such directory");
        assert_eq!(refusal.status, 409);
        assert_eq!(refusal.code, "mount_source_missing");
        assert_eq!(refusal.field, Some(setting));
        assert!(refusal.message.contains(phrase), "{}", refusal.message);
        assert!(refusal.message.contains("operator"), "{}", refusal.message);
        assert!(
            named_command || refusal.message.contains("stratum-host.sh member-dirs"),
            "{}",
            refusal.message
        );
        assert!(
            site.backend.container_count() == 0,
            "{setting}: no worker is left"
        );
    }
}

#[tokio::test]
async fn bound_applications_follow_the_owner_and_stay_out_of_jobs() {
    let site = Site::new();
    let runner = site
        .workspace_runner(WorkspaceExtras {
            bindings_root: Some("/srv/bindings/".into()),
            sidecar_dir: Some("/srv/shared".into()),
            ..WorkspaceExtras::default()
        })
        .await;
    for (owner, slot) in [(did(2), "slot0"), (did(3), "slot1")] {
        site.plant_marker(&marker_for(slot, owner, 1));
        runner
            .ensure_workspace(&WorkspaceEnsureRequest {
                owner,
                generation: 1,
                slot: slot.to_owned(),
            })
            .await
            .expect("workspace");
    }
    runner
        .create(create_with(did(2), lease(1), "slot0", WorkspaceMode::Write))
        .await
        .expect("job");
    let specs = site.backend.created_specs();
    let mut count = 0;
    let mut jobs = 0;
    for spec in specs.iter().filter(|s| s.labels.contains_key(LABEL_OWNER)) {
        let private: Vec<_> = spec
            .mounts
            .iter()
            .filter(|m| m.source.starts_with("/srv/bindings/"))
            .collect();
        if spec
            .labels
            .get(LABEL_ROLE)
            .is_some_and(|r| r == ROLE_WORKSPACE)
        {
            count += 1;
            assert_eq!(private.len(), 2);
            for (dir, target) in [("skills", "/run/skills"), ("sockets", "/run/member-apps")] {
                let expected = format!("/srv/bindings/{}/{dir}", spec.labels[LABEL_OWNER]);
                assert!(private
                    .iter()
                    .any(|m| m.source == expected && m.target == target && m.read_only));
            }
            assert!(spec
                .mounts
                .iter()
                .any(|m| m.target == "/run/sidecars" && m.source == "/srv/shared" && m.read_only));
        } else {
            jobs += 1;
            assert!(!spec.mounts.iter().any(|m| m.target == "/run/sidecars"));
            assert_eq!(private.len(), 0);
        }
    }
    assert_eq!(count, 2);
    assert_eq!(jobs, 1);
}

#[tokio::test]
async fn writable_service_mount_is_replaced_once_before_attach() {
    use crate::backend::{ContainerId, RuntimeBackend};
    let site = Site::new();
    let owner = did(2);
    site.plant_marker(&marker_for("slot0", owner, 1));
    let config = WorkspaceExtras {
        sidecar_dir: Some("/srv/shared".into()),
        ..WorkspaceExtras::default()
    };
    let runner = site.workspace_runner(config.clone()).await;
    let request = ensure_for(owner, "slot0");
    let fresh = runner.ensure_workspace(&request).await.unwrap();
    let mut spec = workspace_specs_of(&site, owner)[0].clone();
    site.backend
        .force_remove(&ContainerId::parse(&fresh.container_id).unwrap())
        .await
        .unwrap();
    spec.mounts
        .iter_mut()
        .find(|m| m.target == "/run/sidecars")
        .unwrap()
        .read_only = false;
    let old = site.backend.adopt(spec, ContainerState::Running);
    let upgraded = site.workspace_runner(config).await;
    assert!(!force_removed(&site, old.as_str()));
    assert!(upgraded
        .open_workspace_pty(&attach_args(owner, "slot0"))
        .await
        .is_err());
    assert_eq!(exec_calls(&site), 0);
    let replacement = upgraded.ensure_workspace(&request).await.unwrap();
    assert!(!replacement.reused);
    assert!(force_removed(&site, old.as_str()));
    let next = upgraded.ensure_workspace(&request).await.unwrap();
    assert!(next.reused);
    assert_eq!(next.container_id, replacement.container_id);
    assert_eq!(site.backend.container_count(), 1);
}
