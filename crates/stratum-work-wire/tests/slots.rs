//! Step 3b-3 on `runner.sock`: the slot wire types (round trips, unknown
//! members, tolerant answers), the client's `reserve` and `wipe`, and the
//! `ScriptedRunner` double's slot behaviour.

use std::time::Duration;

use stratum_node_core::{
    DidNostr, ErrorCode, ImageId, InstallationId, JobLimits, PodPath, UnixTime, WorkspaceMode,
};
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret};
use stratum_work_wire::runner::{
    codes, is_slot_name, slot_container_name, BlockedEntry, ClientError, ContainerState,
    CreateRequest, Info, JobEnv, ReserveRequest, Reserved, RunLimits, SlotInfo, SlotMarker,
    SlotProblem, SlotRole, WipeRequest, Wiped, WireError, WorkspaceMount, LABEL_ROLE, LABEL_RUNNER,
    LABEL_SLOT, RESERVE_TIMEOUT, WIPE_PROFILE_VERSION, WIPE_REPORT_TARGET, WIPE_TIMEOUT,
    WORKSPACE_TARGET,
};
use stratum_work_wire::testing::{ReserveBehaviour, RunnerCall, ScriptedRunner, WipeBehaviour};

const NODE: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const OWNER: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
const OTHER: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";

const TOTAL: u64 = 1_182_793_728;
const USABLE: u64 = 1_077_936_128;
const MIN: u64 = 1_073_741_824;

fn node() -> DidNostr {
    DidNostr::from_hex(NODE).expect("node")
}

fn owner() -> DidNostr {
    DidNostr::from_hex(OWNER).expect("owner")
}

fn other() -> DidNostr {
    DidNostr::from_hex(OTHER).expect("other")
}

fn image() -> ImageId {
    ImageId::from_digest([0xcd; 32])
}

fn free(slot: &str) -> SlotInfo {
    SlotInfo {
        slot: slot.to_owned(),
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
        marker: None,
        wiping: false,
        problem: None,
    }
}

fn marker(owner: DidNostr, generation: u64) -> SlotMarker {
    SlotMarker { owner, generation }
}

fn reserve_for(owner: DidNostr, generation: u64) -> ReserveRequest {
    ReserveRequest {
        owner,
        generation,
        min_usable_bytes: MIN,
    }
}

fn runner() -> (tempfile::TempDir, ScriptedRunner) {
    let dir = tempfile::tempdir().expect("dir");
    let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node()).expect("start");
    runner.add_image(image(), Vec::new());
    runner.set_slots(vec![free("slot0"), free("slot1")]);
    (dir, runner)
}

fn create(lease: u8, generation: u64, workspace: Option<WorkspaceMount>) -> CreateRequest {
    CreateRequest {
        lease: LeaseId::from_bytes([lease; 16]),
        owner: owner(),
        generation,
        installation: InstallationId::from_bytes([9; 16]),
        image_id: image(),
        limits: RunLimits::from(JobLimits::DEFAULT),
        env: JobEnv {
            lease_secret: LeaseSecret::generate().expect("secret"),
            lease_deadline: UnixTime::from_secs(1_800_000_000),
            pod: PodPath::pod_root(&owner()),
            installation: InstallationId::from_bytes([9; 16]),
            period: 1,
            period_start: None,
            period_end: None,
        },
        workspace,
        egress: false,
        not_after: not_after(),
    }
}

fn mount(slot: &str, mode: WorkspaceMode) -> WorkspaceMount {
    WorkspaceMount {
        slot: slot.to_owned(),
        mode,
    }
}

/// The status, code and field of a refusal.
fn refusal<T: std::fmt::Debug>(result: Result<T, ClientError>) -> (u16, String, Option<String>) {
    match result {
        Err(ClientError::Refused {
            status,
            code,
            field,
            ..
        }) => (status, code, field),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn mismatch(field: &str) -> (u16, String, Option<String>) {
    (409, "workspace_mismatch".to_owned(), Some(field.to_owned()))
}

// ---- wire types -------------------------------------------------------

#[test]
fn e3b_28_the_slot_constants_are_the_plans() {
    assert_eq!(LABEL_SLOT, "org.stratum.slot", "slot label");
    assert_eq!(LABEL_ROLE, "org.stratum.role", "role label");
    assert_eq!(LABEL_RUNNER, "org.stratum.runner", "runner label");
    assert_eq!(WIPE_PROFILE_VERSION, "wipe/1", "wipe profile");
    assert_eq!(WORKSPACE_TARGET, "/workspace", "workspace target");
    assert_eq!(
        WIPE_REPORT_TARGET, "/run/stratum-wipe/report.json",
        "report target"
    );
    assert_eq!(WIPE_TIMEOUT, Duration::from_secs(1800), "wipe timeout");
    assert_eq!(RESERVE_TIMEOUT, Duration::from_secs(90), "reserve timeout");
    assert_eq!(codes::SLOT_TOO_SMALL, "slot_too_small", "code");
    assert_eq!(codes::WIPE_RUNNING, "wipe_running", "code");
    assert_eq!(codes::WIPE_FAILED, "wipe_failed", "code");
    assert_eq!(SlotRole::Wipe.as_str(), "wipe", "role");
    assert_eq!(SlotRole::Check.as_str(), "check", "role");
    assert_eq!(
        slot_container_name(&node(), SlotRole::Wipe, "slot12"),
        "stratum-79be667ef9dcbbac-wipe-slot12",
        "wipe container name"
    );
    assert_eq!(
        slot_container_name(&node(), SlotRole::Check, "slot0"),
        "stratum-79be667ef9dcbbac-check-slot0",
        "check container name"
    );
}

#[test]
fn e3b_28_a_slot_name_is_slot_and_one_to_three_digits() {
    for good in ["slot0", "slot9", "slot10", "slot007", "slot999"] {
        assert!(is_slot_name(good), "{good} is a slot name");
    }
    for bad in [
        "",
        "slot",
        "slot1000",
        "Slot1",
        "slot-1",
        "slot1a",
        "slot1 ",
        " slot1",
        "slot1/x",
        "slot1/../slot2",
        "markers",
        "reports",
        "..",
        "slot١",
        "xslot1",
        "slot+1",
    ] {
        assert!(!is_slot_name(bad), "{bad:?} is not a slot name");
    }
}

#[test]
fn e3b_28_slot_problems_have_fixed_names_and_read_back() {
    let expected = [
        (SlotProblem::NotMounted, "not_mounted", true),
        (SlotProblem::NotExt4, "not_ext4", true),
        (SlotProblem::WrongOwner, "wrong_owner", true),
        (SlotProblem::SizeChanged, "size_changed", true),
        (SlotProblem::FilesystemChanged, "filesystem_changed", true),
        (SlotProblem::MarkerUnreadable, "marker_unreadable", false),
        (SlotProblem::MarkerOtherNode, "marker_other_node", false),
        (SlotProblem::Unreadable, "unreadable", false),
    ];
    assert_eq!(SlotProblem::ALL.len(), expected.len(), "every problem");
    for (problem, name, filesystem) in expected {
        assert!(SlotProblem::ALL.contains(&problem), "{name} is in ALL");
        assert_eq!(problem.as_str(), name, "name");
        assert_eq!(problem.to_string(), name, "display");
        assert_eq!(SlotProblem::from_name(name), Some(problem), "from name");
        assert_eq!(
            serde_json::to_string(&problem).expect("serialise"),
            format!("\"{name}\""),
            "wire form"
        );
        assert_eq!(
            serde_json::from_str::<SlotProblem>(&format!("\"{name}\"")).expect("parse"),
            problem,
            "round trip"
        );
        assert_eq!(problem.is_filesystem(), filesystem, "{name} is_filesystem");
    }
    for unknown in [
        "marker",
        "not_empty",
        "daemon_view_differs",
        "NotMounted",
        "",
    ] {
        assert_eq!(SlotProblem::from_name(unknown), None, "{unknown:?}");
    }
    assert!(
        serde_json::from_str::<SlotProblem>("\"NotMounted\"").is_err(),
        "names are exact"
    );
}

#[test]
fn e3b_28_slot_info_round_trips_and_reads_a_3b2_answer() {
    let slot = SlotInfo {
        slot: "slot1".to_owned(),
        total_bytes: TOTAL,
        usable_bytes: Some(USABLE),
        marker: Some(marker(owner(), 3)),
        wiping: true,
        problem: Some(SlotProblem::SizeChanged),
    };
    let text = serde_json::to_string(&slot).expect("serialise");
    assert_eq!(
        text,
        format!(
            r#"{{"slot":"slot1","total_bytes":{TOTAL},"usable_bytes":{USABLE},"marker":{{"owner":"{OWNER}","generation":3}},"wiping":true,"problem":"size_changed"}}"#
        ),
        "wire form: the marker's owner is 64 hex digits"
    );
    assert_eq!(
        serde_json::from_str::<SlotInfo>(&text).expect("parse"),
        slot,
        "round trip"
    );
    // An answer without the two new members (a 3b-2 runner's shape).
    let old: SlotInfo = serde_json::from_str(
        r#"{"slot":"slot0","total_bytes":5,"usable_bytes":null,"marker":null}"#,
    )
    .expect("an older answer");
    assert!(!old.wiping, "wiping defaults to false");
    assert_eq!(old.problem, None, "problem defaults to none");
    // The whole info answer carries them.
    let info: Info = serde_json::from_str(&format!(
        r#"{{"boot":"{}","node":"did:nostr:{NODE}","daemon":{{"version":"29.0","cgroup_version":2,
            "cgroup_driver":"systemd","live_restore":false,"security_options":[]}},"images":[],
            "slots":[{text}]}}"#,
        "01".repeat(16)
    ))
    .expect("info");
    assert_eq!(info.slots, vec![slot], "slots in info");
}

#[test]
fn e3b_28_the_reserve_body_round_trips_and_denies_unknown_members() {
    let body = reserve_for(owner(), 3);
    let text = serde_json::to_string(&body).expect("serialise");
    assert_eq!(
        text,
        format!(r#"{{"owner":"{OWNER}","generation":3,"min_usable_bytes":{MIN}}}"#),
        "wire form"
    );
    assert_eq!(
        serde_json::from_str::<ReserveRequest>(&text).expect("parse"),
        body,
        "round trip"
    );
    for refused in [
        format!(r#"{{"owner":"{OWNER}","generation":3,"min_usable_bytes":1,"slot":"slot0"}}"#),
        format!(r#"{{"owner":"{OWNER}","generation":3}}"#),
        format!(r#"{{"owner":"did:nostr:{OWNER}","generation":3,"min_usable_bytes":1}}"#),
        format!(r#"{{"owner":"{OWNER}","generation":-1,"min_usable_bytes":1}}"#),
        r#"{"generation":3,"min_usable_bytes":1}"#.to_owned(),
    ] {
        assert!(
            serde_json::from_str::<ReserveRequest>(&refused).is_err(),
            "refused: {refused}"
        );
    }
}

#[test]
fn e3b_29_the_wipe_body_round_trips_requires_expect_and_denies_unknown_members() {
    let pending = WipeRequest {
        expect: Some(marker(owner(), 3)),
        quarantined: false,
    };
    let text = serde_json::to_string(&pending).expect("serialise");
    assert_eq!(
        text,
        format!(r#"{{"expect":{{"owner":"{OWNER}","generation":3}},"quarantined":false}}"#),
        "wire form"
    );
    assert_eq!(
        serde_json::from_str::<WipeRequest>(&text).expect("parse"),
        pending,
        "round trip"
    );
    let quarantined: WipeRequest =
        serde_json::from_str(r#"{"expect":null,"quarantined":true}"#).expect("quarantined");
    assert_eq!(
        quarantined,
        WipeRequest {
            expect: None,
            quarantined: true
        },
        "a quarantined wipe"
    );
    let defaulted: WipeRequest = serde_json::from_str(r#"{"expect":null}"#).expect("defaulted");
    assert!(!defaulted.quarantined, "quarantined defaults to false");
    for refused in [
        "{}".to_owned(),
        r#"{"quarantined":true}"#.to_owned(),
        r#"{"expect":null,"quarantined":true,"force":true}"#.to_owned(),
        r#"{"expect":null,"quarantined":"yes"}"#.to_owned(),
        format!(r#"{{"expect":{{"owner":"{OWNER}"}},"quarantined":false}}"#),
        format!(r#"{{"expect":"{OWNER}","quarantined":false}}"#),
    ] {
        assert!(
            serde_json::from_str::<WipeRequest>(&refused).is_err(),
            "refused: {refused}"
        );
    }
}

#[test]
fn e3b_29_answers_round_trip_and_ignore_members_they_do_not_name() {
    let reserved = Reserved {
        slot: "slot0".to_owned(),
        total_bytes: TOTAL,
        usable_bytes: USABLE,
    };
    let text = serde_json::to_string(&reserved).expect("serialise");
    assert_eq!(
        text,
        format!(r#"{{"slot":"slot0","total_bytes":{TOTAL},"usable_bytes":{USABLE}}}"#),
        "reserved wire form"
    );
    assert_eq!(
        serde_json::from_str::<Reserved>(&text).expect("parse"),
        reserved,
        "reserved round trip"
    );
    let wiped = Wiped {
        slot: "slot1".to_owned(),
        entries_removed: 1234,
    };
    let text = serde_json::to_string(&wiped).expect("serialise");
    assert_eq!(
        text, r#"{"slot":"slot1","entries_removed":1234}"#,
        "wiped wire form"
    );
    assert_eq!(
        serde_json::from_str::<Wiped>(&text).expect("parse"),
        wiped,
        "wiped round trip"
    );
    let newer: Wiped = serde_json::from_str(r#"{"slot":"slot1","entries_removed":2,"took_ms":7}"#)
        .expect("a newer runner's answer");
    assert_eq!(newer.entries_removed, 2, "tolerant");
    let blocked = BlockedEntry {
        path: "a/b\\xff".to_owned(),
        reason: "mount_point".to_owned(),
    };
    let text = serde_json::to_string(&blocked).expect("serialise");
    assert_eq!(
        serde_json::from_str::<BlockedEntry>(&text).expect("parse"),
        blocked,
        "blocked entry round trip"
    );
}

#[test]
fn e3b_29_an_error_answer_carries_blocked_only_when_there_is_any() {
    let plain = WireError::new("conflict", "busy", Some("slot"));
    let text = serde_json::to_string(&plain).expect("serialise");
    assert_eq!(
        text, r#"{"error":{"code":"conflict","message":"busy","field":"slot"}}"#,
        "no blocked member on an ordinary refusal"
    );
    let back: WireError = serde_json::from_str(&text).expect("parse");
    assert!(back.error.blocked.is_empty(), "absent reads as empty");
    let entries = vec![
        BlockedEntry {
            path: "a/b".to_owned(),
            reason: "mount_point".to_owned(),
        },
        BlockedEntry {
            path: "c".to_owned(),
            reason: "not_owned".to_owned(),
        },
    ];
    let incomplete =
        WireError::new("workspace_wipe_incomplete", "stopped", None).with_blocked(entries.clone());
    let text = serde_json::to_string(&incomplete).expect("serialise");
    assert_eq!(
        text,
        r#"{"error":{"code":"workspace_wipe_incomplete","message":"stopped","blocked":[{"path":"a/b","reason":"mount_point"},{"path":"c","reason":"not_owned"}]}}"#,
        "blocked wire form"
    );
    let back: WireError = serde_json::from_str(&text).expect("parse");
    assert_eq!(back, incomplete, "round trip");
    assert_eq!(back.error.blocked, entries, "entries");
}

// ---- the client and the scripted runner --------------------------------

#[test]
fn e3b_28_a_runner_without_slots_lists_none_and_refuses_a_workspace_create() {
    let dir = tempfile::tempdir().expect("dir");
    let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node()).expect("start");
    runner.add_image(image(), Vec::new());
    let client = runner.client();
    assert!(client.info().expect("info").slots.is_empty(), "no slots");
    assert_eq!(
        refusal(client.reserve("slot0", &reserve_for(owner(), 1))),
        (404, "not_found".to_owned(), None),
        "reserve of an unconfigured slot"
    );
    assert_eq!(
        refusal(client.wipe(
            "slot0",
            &WipeRequest {
                expect: None,
                quarantined: true
            }
        )),
        (404, "not_found".to_owned(), None),
        "wipe of an unconfigured slot"
    );
    assert_eq!(
        refusal(client.create(&create(1, 1, Some(mount("slot0", WorkspaceMode::Write))))),
        mismatch("marker"),
        "a workspace create without the slot"
    );
    assert!(runner.containers().is_empty(), "nothing was created");
}

#[test]
fn e3b_28_reserve_writes_the_marker_and_is_idempotent_for_the_same_owner_and_generation() {
    let (_dir, runner) = runner();
    let client = runner.client().with_timeout(RESERVE_TIMEOUT);
    let request = reserve_for(owner(), 3);
    let reserved = client.reserve("slot0", &request).expect("reserve");
    assert_eq!(
        reserved,
        Reserved {
            slot: "slot0".to_owned(),
            total_bytes: TOTAL,
            usable_bytes: USABLE
        },
        "the sizes"
    );
    let info = client.info().expect("info");
    assert_eq!(
        info.slots[0].marker,
        Some(marker(owner(), 3)),
        "the marker is in the slot list"
    );
    assert_eq!(info.slots[1].marker, None, "the other slot is untouched");
    assert_eq!(
        client.reserve("slot0", &request).expect("again"),
        reserved,
        "the same answer again"
    );
    assert_eq!(runner.slots(), info.slots, "a repeat changes nothing");
    let recorded: Vec<RunnerCall> = runner
        .calls()
        .into_iter()
        .filter(|call| matches!(call, RunnerCall::Reserve { .. }))
        .collect();
    assert_eq!(
        recorded,
        vec![
            RunnerCall::Reserve {
                slot: "slot0".to_owned(),
                request
            },
            RunnerCall::Reserve {
                slot: "slot0".to_owned(),
                request
            },
        ],
        "both reserves recorded with the slot and the body"
    );
}

#[test]
fn e3b_28_reserve_refuses_another_marker_a_problem_a_wipe_begun_and_a_small_slot() {
    let (_dir, runner) = runner();
    let client = runner.client();
    client
        .reserve("slot0", &reserve_for(owner(), 3))
        .expect("first");
    // Another owner, and the same owner in another generation.
    assert_eq!(
        refusal(client.reserve("slot0", &reserve_for(other(), 1))),
        mismatch("marker"),
        "another owner's marker"
    );
    assert_eq!(
        refusal(client.reserve("slot0", &reserve_for(owner(), 4))),
        mismatch("marker"),
        "another generation's marker"
    );
    assert_eq!(
        runner.slots()[0].marker,
        Some(marker(owner(), 3)),
        "the marker is never overwritten"
    );
    // A problem is named in the field, marked or not.
    for problem in SlotProblem::ALL {
        assert!(
            runner.update_slot("slot1", |slot| slot.problem = Some(problem)),
            "slot1 is listed"
        );
        assert_eq!(
            refusal(client.reserve("slot1", &reserve_for(other(), 1))),
            mismatch(problem.as_str()),
            "{problem}"
        );
    }
    assert!(
        runner.update_slot("slot1", |slot| {
            slot.problem = None;
            slot.wiping = true;
        }),
        "slot1 is listed"
    );
    assert_eq!(
        refusal(client.reserve("slot1", &reserve_for(other(), 1))),
        mismatch("marker"),
        "a wipe begun"
    );
    assert!(
        runner.update_slot("slot1", |slot| {
            slot.wiping = false;
            slot.usable_bytes = Some(MIN - 1);
        }),
        "slot1 is listed"
    );
    assert_eq!(
        refusal(client.reserve("slot1", &reserve_for(other(), 1))),
        (409, "slot_too_small".to_owned(), None),
        "one byte below the minimum"
    );
    assert_eq!(runner.slots()[1].marker, None, "no marker was written");
    assert!(
        !runner.update_slot("slot9", |_| ()),
        "an unlisted slot is reported"
    );
}

#[test]
fn e3b_28_scripted_reserve_refusals_change_nothing() {
    let (_dir, runner) = runner();
    let client = runner.client();
    let before = runner.slots();
    for field in ["not_empty", "daemon_view_differs", "not_mounted"] {
        runner.set_reserve(ReserveBehaviour::Mismatch(field));
        assert_eq!(
            refusal(client.reserve("slot0", &reserve_for(owner(), 1))),
            mismatch(field),
            "{field}"
        );
    }
    runner.set_reserve(ReserveBehaviour::TooSmall);
    assert_eq!(
        refusal(client.reserve("slot0", &reserve_for(owner(), 1))),
        (409, "slot_too_small".to_owned(), None),
        "too small"
    );
    assert_eq!(
        refusal(client.reserve("slot7", &reserve_for(owner(), 1))),
        (404, "not_found".to_owned(), None),
        "an unlisted slot is 404 whatever the script"
    );
    runner.set_reserve(ReserveBehaviour::Down);
    let down = client.reserve("slot0", &reserve_for(owner(), 1));
    assert!(
        matches!(down, Err(ClientError::Io(_))),
        "down is an i/o error, never an answer: {down:?}"
    );
    assert!(
        matches!(runner.calls().last(), Some(RunnerCall::Reserve { .. })),
        "the reserve was still recorded"
    );
    assert!(client.info().is_ok(), "only reserves are down");
    assert_eq!(runner.slots(), before, "no refusal wrote a marker");
    runner.set_reserve(ReserveBehaviour::Ok);
    client
        .reserve("slot0", &reserve_for(owner(), 1))
        .expect("the script can be put back");
}

#[test]
fn e3b_28_create_mounts_a_slot_only_when_its_marker_names_the_owner_and_generation() {
    let (_dir, runner) = runner();
    let client = runner.client();
    // No marker yet.
    assert_eq!(
        refusal(client.create(&create(1, 3, Some(mount("slot0", WorkspaceMode::Write))))),
        mismatch("marker"),
        "an unmarked slot"
    );
    client
        .reserve("slot0", &reserve_for(owner(), 3))
        .expect("reserve");
    client
        .reserve("slot1", &reserve_for(other(), 1))
        .expect("the other owner's slot");
    assert_eq!(
        refusal(client.create(&create(2, 3, Some(mount("slot1", WorkspaceMode::Read))))),
        mismatch("marker"),
        "another owner's slot"
    );
    assert_eq!(
        refusal(client.create(&create(3, 4, Some(mount("slot0", WorkspaceMode::Write))))),
        mismatch("marker"),
        "the owner's slot of another generation"
    );
    assert_eq!(
        refusal(client.create(&create(4, 3, Some(mount("slot5", WorkspaceMode::Write))))),
        mismatch("marker"),
        "a slot the runner does not list"
    );
    assert!(runner.containers().is_empty(), "no refused create ran");

    let created = client
        .create(&create(5, 3, Some(mount("slot0", WorkspaceMode::Read))))
        .expect("the owner's slot");
    assert_eq!(created.state, ContainerState::Running, "running");
    let listed = client.containers(None).expect("list").containers;
    assert_eq!(listed.len(), 1, "one container");
    assert_eq!(
        listed[0].slot.as_deref(),
        Some("slot0"),
        "the entry names the slot"
    );
    match runner.calls().last() {
        Some(RunnerCall::List(None)) => {}
        other => panic!("expected the list, got {other:?}"),
    }
    let recorded: Vec<Option<WorkspaceMount>> = runner
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RunnerCall::Create(create) => {
                assert!(create.workspace, "a workspace was asked for");
                Some(create.mount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        recorded.last(),
        Some(&Some(mount("slot0", WorkspaceMode::Read))),
        "the recorded create keeps the slot and the mode"
    );

    // A problem or a wipe begun refuses the next create.
    assert!(
        runner.update_slot("slot0", |slot| slot.problem = Some(SlotProblem::NotMounted)),
        "listed"
    );
    assert_eq!(
        refusal(client.create(&create(6, 3, Some(mount("slot0", WorkspaceMode::Write))))),
        mismatch("not_mounted"),
        "an unmounted slot"
    );
    assert!(
        runner.update_slot("slot0", |slot| {
            slot.problem = None;
            slot.wiping = true;
        }),
        "listed"
    );
    assert_eq!(
        refusal(client.create(&create(7, 3, Some(mount("slot0", WorkspaceMode::Write))))),
        mismatch("marker"),
        "a slot whose wipe has begun"
    );
    // A create without a workspace is unaffected and names no slot.
    client.create(&create(8, 3, None)).expect("no workspace");
    let plain = client
        .containers(None)
        .expect("list")
        .containers
        .into_iter()
        .find(|entry| entry.lease == LeaseId::from_bytes([8; 16]))
        .expect("the plain container");
    assert_eq!(plain.slot, None, "no slot");
}

#[test]
fn e3b_29_wipe_clears_the_marker_only_for_the_expected_owner_or_a_quarantined_slot() {
    let (_dir, runner) = runner();
    let client = runner.client().with_timeout(WIPE_TIMEOUT);
    client
        .reserve("slot0", &reserve_for(owner(), 3))
        .expect("reserve");
    runner.set_wipe(WipeBehaviour::Ok(1234));

    // Aimed at another owner, another generation, or nobody.
    for expect in [Some(marker(other(), 3)), Some(marker(owner(), 2)), None] {
        let request = WipeRequest {
            expect,
            quarantined: false,
        };
        assert_eq!(
            refusal(client.wipe("slot0", &request)),
            mismatch("marker"),
            "{expect:?}"
        );
        assert_eq!(
            runner.slots()[0].marker,
            Some(marker(owner(), 3)),
            "a refused wipe keeps the marker"
        );
    }

    let request = WipeRequest {
        expect: Some(marker(owner(), 3)),
        quarantined: false,
    };
    let wiped = client.wipe("slot0", &request).expect("wipe");
    assert_eq!(
        wiped,
        Wiped {
            slot: "slot0".to_owned(),
            entries_removed: 1234
        },
        "the answer"
    );
    assert_eq!(runner.slots()[0].marker, None, "the marker is gone");
    assert!(!runner.slots()[0].wiping, "not wiping");
    assert_eq!(
        runner.calls().last(),
        Some(&RunnerCall::Wipe {
            slot: "slot0".to_owned(),
            request
        }),
        "recorded with the slot and the body"
    );
    // An unmarked slot is wiped for any expectation (a rerun after the
    // marker was removed).
    client.wipe("slot0", &request).expect("again");

    // A quarantined wipe takes whatever the marker names.
    client
        .reserve("slot1", &reserve_for(other(), 7))
        .expect("reserve");
    assert!(
        runner.update_slot("slot1", |slot| slot.wiping = true),
        "listed"
    );
    let quarantined = WipeRequest {
        expect: None,
        quarantined: true,
    };
    client.wipe("slot1", &quarantined).expect("quarantined");
    assert_eq!(runner.slots()[1].marker, None, "the marker is gone");
    assert!(!runner.slots()[1].wiping, "the wipe flag is cleared");
}

#[test]
fn e3b_29_scripted_wipe_refusals_carry_the_codes_and_the_blocked_entries() {
    let (_dir, runner) = runner();
    let client = runner.client();
    client
        .reserve("slot0", &reserve_for(owner(), 3))
        .expect("reserve");
    let request = WipeRequest {
        expect: Some(marker(owner(), 3)),
        quarantined: false,
    };
    let marked = runner.slots();

    runner.set_wipe(WipeBehaviour::InUse);
    assert_eq!(
        refusal(client.wipe("slot0", &request)),
        (
            ErrorCode::WORKSPACE_IN_USE.status(),
            "workspace_in_use".to_owned(),
            None
        ),
        "in use"
    );
    assert_eq!(runner.slots(), marked, "in use changes nothing");

    runner.set_wipe(WipeBehaviour::Mismatch);
    assert_eq!(
        refusal(client.wipe("slot0", &request)),
        mismatch("marker"),
        "mismatch"
    );
    assert_eq!(runner.slots(), marked, "a mismatch changes nothing");

    let entries = vec![BlockedEntry {
        path: "data/mnt".to_owned(),
        reason: "mount_point".to_owned(),
    }];
    runner.set_wipe(WipeBehaviour::Incomplete(entries.clone()));
    let incomplete = client.wipe("slot0", &request).expect_err("incomplete");
    assert_eq!(
        incomplete.code(),
        Some("workspace_wipe_incomplete"),
        "the code"
    );
    assert_eq!(incomplete.blocked(), entries.as_slice(), "the entries");
    assert_eq!(incomplete.field(), None, "no field");
    match &incomplete {
        ClientError::Blocked {
            status, blocked, ..
        } => {
            assert_eq!(
                *status,
                ErrorCode::WORKSPACE_WIPE_INCOMPLETE.status(),
                "409"
            );
            assert_eq!(blocked, &entries, "the entries");
        }
        other => panic!("expected the blocked refusal, got {other:?}"),
    }
    let slot = &runner.slots()[0];
    assert_eq!(slot.marker, Some(marker(owner(), 3)), "the marker stays");
    assert!(slot.wiping, "the slot reports the wipe as begun");

    runner.set_wipe(WipeBehaviour::Running);
    let running = client.wipe("slot0", &request);
    assert_eq!(
        refusal(running),
        (409, "wipe_running".to_owned(), None),
        "running"
    );
    assert!(runner.slots()[0].wiping, "still wiping");
    assert_eq!(
        refusal(client.wipe("slot8", &request)),
        (404, "not_found".to_owned(), None),
        "an unlisted slot is 404 whatever the script"
    );

    // An ordinary refusal has no blocked entries and no field accessor
    // surprises.
    runner.set_wipe(WipeBehaviour::InUse);
    let in_use = client.wipe("slot0", &request).expect_err("in use");
    assert!(in_use.blocked().is_empty(), "no entries");
    assert_eq!(in_use.code(), Some("workspace_in_use"), "the code");

    // The rerun finishes it.
    runner.set_wipe(WipeBehaviour::Ok(17));
    assert_eq!(
        client
            .wipe("slot0", &request)
            .expect("rerun")
            .entries_removed,
        17,
        "the rerun's count"
    );
    assert_eq!(runner.slots()[0].marker, None, "marker gone");
    assert!(!runner.slots()[0].wiping, "not wiping");
}

#[test]
fn e3b_28_the_client_sends_nothing_for_a_malformed_slot_name() {
    let (_dir, runner) = runner();
    let client = runner.client();
    runner.take_calls();
    for bad in [
        "",
        "slot",
        "slot1/../slot0",
        "slot0/wipe",
        "markers",
        "slot1?x=1",
    ] {
        assert!(
            matches!(
                client.reserve(bad, &reserve_for(owner(), 1)),
                Err(ClientError::InvalidSlot)
            ),
            "reserve {bad:?}"
        );
        assert!(
            matches!(
                client.wipe(
                    bad,
                    &WipeRequest {
                        expect: None,
                        quarantined: true
                    }
                ),
                Err(ClientError::InvalidSlot)
            ),
            "wipe {bad:?}"
        );
    }
    assert!(runner.calls().is_empty(), "nothing reached the runner");
    assert_eq!(
        ClientError::InvalidSlot.code(),
        None,
        "not a refusal by the peer"
    );
}

#[test]
fn e3b_28_malformed_slot_bodies_are_400_and_never_act() {
    let (_dir, runner) = runner();
    let before = runner.slots();
    for target in ["/v1/slots/slot0/reserve", "/v1/slots/slot0/wipe"] {
        for body in [
            &b"{}"[..],
            b"not json",
            br#"{"expect":null,"quarantined":true,"extra":1}"#,
            br#"{"owner":"00","generation":1,"min_usable_bytes":1}"#,
        ] {
            // Every body is malformed for both routes: a member is missing,
            // unknown, or not JSON at all.
            let result: Result<serde_json::Value, ClientError> =
                raw_post(runner.socket(), target, body);
            assert_eq!(
                refusal(result),
                (400, "bad_request".to_owned(), Some("body".to_owned())),
                "{target} with {}",
                String::from_utf8_lossy(body)
            );
        }
    }
    assert_eq!(runner.slots(), before, "nothing changed");
    assert!(
        !runner
            .calls()
            .iter()
            .any(|call| matches!(call, RunnerCall::Reserve { .. } | RunnerCall::Wipe { .. })),
        "a body that does not parse is not recorded as a reserve or wipe"
    );
}

/// Posts raw bytes to the scripted runner and reads the answer as the
/// client would.
fn raw_post(
    socket: &std::path::Path,
    target: &str,
    body: &[u8],
) -> Result<serde_json::Value, ClientError> {
    use std::io::{Read, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(socket).map_err(ClientError::Io)?;
    let head = format!(
        "POST {target} HTTP/1.1\r\nhost: runner\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(ClientError::Io)?;
    stream.write_all(body).map_err(ClientError::Io)?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).map_err(ClientError::Io)?;
    let text = String::from_utf8_lossy(&answer);
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or(ClientError::Protocol)?;
    let json = text
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .ok_or(ClientError::Protocol)?;
    if status == 200 {
        return serde_json::from_str(json).map_err(|_| ClientError::Protocol);
    }
    let error: WireError = serde_json::from_str(json).map_err(|_| ClientError::Protocol)?;
    Err(ClientError::Refused {
        status,
        code: error.error.code,
        message: error.error.message,
        field: error.error.field,
    })
}
