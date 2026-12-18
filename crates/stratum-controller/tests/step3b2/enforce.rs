//! Step 3b-2 tests of enforcement, readiness and restore
//! (`work/{enforce,parts}.rs`, `api/members.rs`, `api/lifecycle.rs`,
//! `restore.rs`, `readiness_work.rs`).
//!
//! **Owner: engineer F (Step 3b-2 wave 1).**
//!
//! Each node is a real `stratumd` with pods and work, the in-process
//! signer, `ScriptedRunner` on `runner.sock` and the manual clock.
//! Installations, keys, jobs and leases are written through the store, as
//! the wave-0 wiring tests write them, because the routes that make them
//! belong to other parts of this wave.
//!
//! Rule 3 of "What stopped means" counts from the controller's start on the
//! real `CLOCK_MONOTONIC`, which the manual clock does not drive: nothing
//! can be `stopped` within 30 s of a node's start. Tests that need
//! `stopped` therefore wait for it in real time (each about 35 s); the rule
//! itself is unit-tested over synthetic readings in `work::parts`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use stratum_controller::{restore_with_pods, verify_restore_with_pods};
use stratum_node_core::{
    render_offered, ContainerGrant, DidNostr, EventId, ImageId, InstallationId, NostrSecretKey,
    OfferedGrant, Sha256Digest, UnixTime,
};
use stratum_signer::client::{AdminClient, ClientError as SignerError};
use stratum_signer::wire::{CreateKeyRequest, KeyState};
use stratum_store::{
    Actor, ClaimArgs, Consent, GrantRecord, InstallationKey, KeyDisableReason, Mutation,
    NewApplication, NewInstallation, NewJob, OfferedContainer, StoredResponse,
};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{ContainerEntry, ContainerState};
use stratum_work_wire::testing::{RunnerCall, ScriptedRunner};

use crate::common::{
    active, admin, bind, fresh, listing, operation_body, pq_identity, tenant_a, tenant_b,
    write_0600, GateMode, GateSim, Node, PodStandIn, Req, Resp, Start, Volume, ORIGIN, T0,
};
use crate::support::{pods_with_work, runner_socket, WorkNode};

#[path = "../step2/relay.rs"]
#[expect(
    dead_code,
    reason = "the Step 3b-1 relay is shared whole; these tests and the stalled-signer tests of `api` use part of it"
)]
pub(crate) mod relay;

/// How long a test waits for the worker to act.
const ACT: Duration = Duration::from_secs(20);

/// Rule 3's margin after a start, plus room for the worker's retry.
const AFTER_MARGIN: Duration = Duration::from_secs(33);

fn image() -> ImageId {
    ImageId::from_digest([0xab; 32])
}

/// Polls `check` every 200 ms until it holds or `timeout` passes.
fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Sleeps until `mark + after`.
fn sleep_until(mark: Instant, after: Duration) {
    if let Some(left) = (mark + after).checked_duration_since(Instant::now()) {
        std::thread::sleep(left);
    }
}

fn member_path(did: &DidNostr, action: Option<&str>) -> String {
    match action {
        Some(action) => format!("/api/v1/members/{}/{action}", did.to_hex()),
        None => format!("/api/v1/members/{}", did.to_hex()),
    }
}

fn member(node: &Node, did: &DidNostr) -> Value {
    let resp = node.admin_get(&admin(), &member_path(did, None));
    assert_eq!(resp.status, 200, "member: {}", resp.text());
    resp.json()
}

fn lifecycle(node: &Node, key: &NostrSecretKey, action: &str) -> Resp {
    let body = operation_body(node, action);
    let resp = node.admin_post(&admin(), &member_path(&key.public(), Some(action)), &body);
    assert_eq!(resp.status, 200, "{action}: {}", resp.text());
    resp
}

fn readyz(node: &Node) -> Resp {
    node.admin(Req::get("/readyz"))
}

/// A running container of `owner` in `generation`, labelled with lease
/// `[lease; 16]` and installation `[installation; 16]`.
fn container(owner: DidNostr, generation: u64, lease: u8, installation: u8) -> ContainerEntry {
    ContainerEntry {
        lease: LeaseId::from_bytes([lease; 16]),
        owner,
        generation,
        installation: InstallationId::from_bytes([installation; 16]),
        state: ContainerState::Running,
        started_at: Some(UnixTime::from_secs(T0)),
        exit_code: None,
        slot: None,
        held: false,
    }
}

fn state_of(runner: &ScriptedRunner, lease: u8) -> ContainerState {
    runner
        .containers()
        .into_iter()
        .find(|c| c.lease == LeaseId::from_bytes([lease; 16]))
        .map_or(ContainerState::Absent, |c| c.state)
}

fn owner_calls(runner: &ScriptedRunner, owner: DidNostr) -> Vec<RunnerCall> {
    runner
        .calls()
        .into_iter()
        .filter(|call| match call {
            RunnerCall::StopOwner(o) => *o == owner,
            RunnerCall::List(o) => *o == Some(owner),
            _ => false,
        })
        .collect()
}

fn generation_of(node: &Node, owner: DidNostr) -> u64 {
    node.store()
        .member(owner)
        .expect("read")
        .expect("member")
        .generation()
}

// ------------------------------------------------------------- seeding

fn mutation(signer: DidNostr, operation: &str, tag: u8, kind: u8, now: UnixTime) -> Mutation {
    let mut bytes = [tag; 32];
    bytes[0] = kind;
    Mutation::new(EventId::from_bytes(bytes), signer, now)
        .with_operation_id(operation.parse().expect("operation id"))
        .with_request_sha256(Sha256Digest::of(operation.as_bytes()))
}

fn ok<T>(_: &T) -> StoredResponse {
    StoredResponse::new(200, b"{}".to_vec())
}

fn combine(rows: &[GrantRecord]) -> [u8; 32] {
    let containers = rows
        .iter()
        .map(|row| stratum_node_core::OfferedContainer {
            path: stratum_node_core::ContainerPath::parse(&row.container_path).expect("path"),
            turtle: row.offered_turtle.clone(),
            sha256: Sha256Digest::from_bytes(row.offered_sha256),
        })
        .collect();
    *OfferedGrant::from_containers(containers).sha256.as_bytes()
}

/// The offered authorisation of one granted container, rendered for key
/// `pk` of `owner`.
fn offered(pk: DidNostr, owner: DidNostr) -> Vec<OfferedContainer> {
    let grants: Vec<ContainerGrant> = serde_json::from_value(json!([
        {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]}
    ]))
    .expect("grant");
    render_offered(&pk, &owner, &grants)
        .containers
        .into_iter()
        .map(|c| OfferedContainer {
            path: c.path.as_str().to_owned(),
            turtle: c.turtle,
            sha256: *c.sha256.as_bytes(),
        })
        .collect()
}

/// An `active` installation with a key the signer made and enabled.
struct Seeded {
    application: String,
    installation: String,
    pk: DidNostr,
}

/// Writes, through the store, an approved application `[app; 16]` (once),
/// an `active` installation of `owner` tagged `tag` with a key made by the
/// signer at `signer_admin`, consented, and enabled and confirmed at the
/// signer.
fn seed(node: &Node, signer_admin: &PathBuf, owner: &NostrSecretKey, app: u8, tag: u8) -> Seeded {
    let owner = owner.public();
    let now = UnixTime::from_secs(node.now());
    let application = format!("{app:02x}").repeat(16);
    let installation = format!("{tag:02x}").repeat(16);
    let mut store = node.store();
    let generation = generation_of(node, owner);
    if store.application(&application).expect("read").is_none() {
        store
            .approve_application(
                &mutation(admin().public(), &format!("approve-{app}"), app, 1, now),
                &NewApplication {
                    id: application.clone(),
                    name: "report".to_owned(),
                    version: "1.0.0".to_owned(),
                    image_id: image().as_str().to_owned(),
                    manifest_json: r#"{"name":"report","max_body_bytes":65536}"#.to_owned(),
                    egress: stratum_node_core::EgressApproval::default(),
                },
                ok,
            )
            .expect("approve");
    }
    store
        .create_installation(
            &mutation(owner, &format!("install-{tag}"), tag, 2, now),
            &NewInstallation {
                id: installation.clone(),
                application: application.clone(),
                schedule_secs: 0,
                workspace_mode: stratum_store::WorkspaceMode::None,
                calendar: None,
            },
            &stratum_store::InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create installation");
    let signer = AdminClient::new(signer_admin);
    let created = signer
        .create_key(&CreateKeyRequest {
            installation: installation.clone(),
            owner,
            generation,
            origin: ORIGIN.to_owned(),
        })
        .expect("the signer makes the key");
    let offered = offered(created.pk, owner);
    store
        .attach_installation_key(
            &installation,
            &InstallationKey {
                pk: created.pk,
                origin: ORIGIN.to_owned(),
            },
            &offered,
            now,
        )
        .expect("attach");
    let rows = store.grant_records(&installation).expect("rows");
    let consented = store
        .consent_installation(
            &mutation(owner, &format!("consent-{tag}"), tag, 3, now),
            &installation,
            &Consent {
                grant_sha256: combine(&rows),
                request: b"{}".to_vec(),
                event: b"{}".to_vec(),
                egress_terms_sha256: None,
            },
            &[],
            combine,
            |_| stratum_store::EgressOffer::none(),
            ok,
        )
        .expect("consent");
    let stratum_store::Outcome::Fresh { value, .. } = consented else {
        panic!("a fresh consent");
    };
    let rev = value.key.key_rev();
    let answer = signer
        .enable(&created.pk, rev)
        .expect("enable at the signer");
    store
        .record_app_key_confirmation(
            created.pk,
            &stratum_store::KeyConfirmation {
                state: stratum_store::ConfirmedKeyState::Enabled,
                rev: answer.rev,
                boot: answer.boot.to_hex(),
            },
        )
        .expect("confirm");
    Seeded {
        application,
        installation,
        pk: created.pk,
    }
}

/// The signer's view of `pk`: its state, revision and open windows, or
/// `None` once destroyed.
fn signer_key(signer_admin: &PathBuf, pk: DidNostr) -> Option<(KeyState, u64, u32)> {
    AdminClient::new(signer_admin)
        .list_keys()
        .expect("list keys")
        .keys
        .into_iter()
        .find(|k| k.pk == pk)
        .map(|k| (k.state, k.rev, k.windows))
}

// --------------------------------------------------------------- tests

/// E3b.25, plan risk 4: suspending a member stops every container of the
/// member, of every generation (an owner stop, not the leases the store
/// remembers), and no other member's. Within 30 s of the start nothing is
/// `stopped`, so the member's parts read `work: stopping` and its
/// enforcement `enforcing`.
#[test]
fn e3b_25_suspension_stops_every_generation_of_the_owners_containers_and_no_other() {
    let mark = Instant::now();
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    let generation = generation_of(&work.node, a);
    work.runner
        .insert_container(container(a, generation, 0x11, 0x71), image());
    work.runner.insert_container(
        container(a, generation.saturating_sub(1), 0x12, 0x72),
        image(),
    );
    work.runner
        .insert_container(container(tenant_b().public(), 1, 0x21, 0x81), image());

    lifecycle(&work.node, &tenant_a(), "suspend");
    wait_for("both of A's containers stopped", ACT, || {
        !state_of(&work.runner, 0x11).may_run() && !state_of(&work.runner, 0x12).may_run()
    });
    // B's container carries no lease the store knows, so the container
    // reconcile (engineer E) stops it by lease; enforcement never stops B
    // as an owner.
    assert!(
        !work
            .runner
            .calls()
            .contains(&RunnerCall::StopOwner(tenant_b().public())),
        "another member's work is not stopped by A's suspension"
    );
    assert!(
        work.runner.calls().contains(&RunnerCall::StopOwner(a)),
        "the owner was stopped as a whole"
    );

    let view = member(&work.node, &a);
    assert_eq!(view["keys"], "disabled", "A has no key: {view}");
    assert!(
        view["authorisation"] == "enforcing" || view["authorisation"] == "enforced",
        "authorisation is reported: {view}"
    );
    if mark.elapsed() < Duration::from_secs(29) {
        assert_eq!(
            view["work"], "stopping",
            "no list within 30 s of the start proves anything: {view}"
        );
        assert_eq!(view["enforcement"], "enforcing", "{view}");
    }
}

/// E3b.23: `work` becomes `stopped` only through a list that began at
/// least 30 s after the controller started; `enforcement` stays
/// `enforcing` while `authorisation` is (the conjunction itself is
/// unit-tested in `work::parts`).
#[test]
fn e3b_23_work_is_stopped_only_by_a_list_that_began_30_s_after_the_start() {
    let mark = Instant::now();
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    work.runner
        .insert_container(container(a, 1, 0x31, 0x71), image());
    lifecycle(&work.node, &tenant_a(), "suspend");

    wait_for("work stopped", Duration::from_secs(60), || {
        member(&work.node, &a)["work"] == "stopped"
    });
    assert!(
        mark.elapsed() >= Duration::from_secs(30),
        "stopped {:?} after the start",
        mark.elapsed()
    );
    let view = member(&work.node, &a);
    assert_eq!(view["keys"], "disabled", "{view}");
    assert_eq!(
        view["enforcement"], "enforcing",
        "the gate and the proxy have not acknowledged: {view}"
    );
    // The gate's and the proxy's fallbacks run out on the manual clock: no
    // proxy has polled, so 310 s after the start the proxy's part is
    // `enforced` too, and with every part done so is `enforcement`.
    work.node.clock.advance(311);
    let view = member(&work.node, &a);
    assert_eq!(view["work"], "stopped", "{view}");
    assert_eq!(view["authorisation"], "enforced", "{view}");
    assert_eq!(view["enforcement"], "enforced", "{view}");
}

/// E3b.22 (finding 2): a failed owner stop is retried and never followed by
/// a proving list. The owner's workspace worker, which the job list does
/// not show, goes on running while the stop fails; `work` stays
/// `stopping` and no list is sent for the owner; once the stop works the
/// worker is stopped and the scope proven.
#[test]
fn e3b_22_a_failed_owner_stop_is_retried_and_never_proven_while_a_workspace_worker_runs() {
    let mark = Instant::now();
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    work.runner.insert_workspace(a, 1, "slot0");
    work.runner.fail_owner_stops();
    lifecycle(&work.node, &tenant_a(), "suspend");

    sleep_until(mark, AFTER_MARGIN);
    let view = member(&work.node, &a);
    assert_eq!(
        view["work"], "stopping",
        "a stop that failed proves nothing: {view}"
    );
    assert!(
        work.runner.calls().contains(&RunnerCall::StopOwner(a)),
        "the stop was tried"
    );
    assert!(
        !work.runner.calls().contains(&RunnerCall::List(Some(a))),
        "no list followed a failed stop"
    );
    assert_eq!(work.runner.workspaces().len(), 1, "the worker still runs");

    work.runner.allow_owner_stops();
    wait_for("work stopped once the stop works", ACT, || {
        member(&work.node, &a)["work"] == "stopped"
    });
    assert!(
        work.runner.workspaces().is_empty(),
        "the worker was stopped"
    );
}

/// E3b.22 (finding 2): an owner stop that returns `Ok` while the owner's
/// workspace worker still runs proves nothing. The first stop leaves the
/// worker; the work stays `stopping` and no proof is recorded; the retry's
/// stop removes it and the scope is proven.
#[test]
fn e3b_22_a_stop_that_leaves_a_workspace_worker_running_is_not_a_proof() {
    let mark = Instant::now();
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    // An empty list proves nothing until the start margin has passed, so the
    // suspension comes after it: only the worker then blocks the proof.
    sleep_until(mark, AFTER_MARGIN);
    work.runner.insert_workspace(a, 1, "slot0");
    work.runner.keep_workspaces_through_next_owner_stop();
    lifecycle(&work.node, &tenant_a(), "suspend");

    // The first round: the stop succeeded and the list shows the worker.
    wait_for("the first list after the stop", ACT, || {
        work.runner.calls().contains(&RunnerCall::List(Some(a)))
    });
    assert_eq!(work.runner.workspaces().len(), 1, "the worker still runs");
    let view = member(&work.node, &a);
    assert_eq!(
        view["work"], "stopping",
        "a running workspace worker blocks the proof: {view}"
    );

    // No proof was recorded, so the work is retried: a second stop.
    wait_for("the retry's second stop", ACT, || {
        work.runner
            .calls()
            .iter()
            .filter(|call| **call == RunnerCall::StopOwner(a))
            .count()
            >= 2
    });
    wait_for("work stopped once the retry stops the worker", ACT, || {
        member(&work.node, &a)["work"] == "stopped"
    });
    assert!(
        work.runner.workspaces().is_empty(),
        "the worker was stopped"
    );
}

/// E3b.22: with the runner unreachable, `work` stays `stopping` well after
/// the 30 s margin; once it answers again, the retried work stops the
/// containers and proves the scope stopped.
#[test]
fn e3b_22_an_unreachable_runner_keeps_work_stopping() {
    let mark = Instant::now();
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    work.runner
        .insert_container(container(a, 1, 0x41, 0x71), image());
    work.runner.go_down();
    lifecycle(&work.node, &tenant_a(), "suspend");

    sleep_until(mark, AFTER_MARGIN);
    let view = member(&work.node, &a);
    assert_eq!(
        view["work"], "stopping",
        "an unreachable runner is never evidence: {view}"
    );
    assert_eq!(view["enforcement"], "enforcing", "{view}");
    assert_eq!(
        state_of(&work.runner, 0x41),
        ContainerState::Running,
        "nothing reached the runner"
    );

    work.runner.come_up();
    wait_for("work stopped after the runner came back", ACT, || {
        member(&work.node, &a)["work"] == "stopped"
    });
    assert!(
        !state_of(&work.runner, 0x41).may_run(),
        "the container was stopped"
    );
}

/// E3b.22, plan risk 4: work queued for a suspension that has since been
/// resumed does nothing. The runner is down while the suspension's work is
/// tried, the member is resumed, and when the runner comes back no stop or
/// list for the member reaches it.
#[test]
fn e3b_22_enforcement_work_for_a_resumed_suspension_does_nothing() {
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    work.runner
        .insert_container(container(a, 1, 0x51, 0x71), image());
    work.runner.go_down();
    lifecycle(&work.node, &tenant_a(), "suspend");
    std::thread::sleep(Duration::from_secs(1));
    lifecycle(&work.node, &tenant_a(), "resume");
    let _ = work.runner.take_calls();
    work.runner.come_up();

    std::thread::sleep(Duration::from_secs(12));
    assert_eq!(
        owner_calls(&work.runner, a),
        Vec::new(),
        "no stop or list for a resumed member"
    );
    // The container carries no lease the store knows, so the container
    // reconcile (engineer E) may stop it by lease; the resumed suspension's
    // enforcement sends nothing for the owner (asserted above).
    let view = member(&work.node, &a);
    assert_eq!(
        view["work"],
        Value::Null,
        "parts only while suspended: {view}"
    );
}

/// The stop timeout is at least 30 s, never the client's 10 s default: with
/// every runner answer delayed 12 s, stops and lists still complete and the
/// scope is proven stopped.
#[test]
fn e3b_23_stops_and_lists_wait_at_least_30_s_for_the_runner() {
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    work.runner
        .insert_container(container(a, 1, 0x61, 0x71), image());
    work.runner.set_delay(Duration::from_secs(12));
    lifecycle(&work.node, &tenant_a(), "suspend");
    wait_for(
        "work stopped with a slow runner",
        Duration::from_secs(100),
        || member(&work.node, &a)["work"] == "stopped",
    );
    assert!(
        !state_of(&work.runner, 0x61).may_run(),
        "the container was stopped"
    );
}

/// E3b.26 (with the signer's answers delayed): a resume's enable that never
/// reached the signer, delivered after a later suspension, does not undo
/// it. While the signer holds the late enable, `keys` reads `disabling`;
/// once the key sync re-disables it at a higher revision, `disabled`; and
/// the same late enable delivered again is refused as stale.
#[test]
fn e3b_26_a_delayed_enable_does_not_undo_a_later_suspension() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let relay = relay::Relay::start(
        volume.dir.path().join("relay.sock"),
        volume.signer_admin.clone(),
    );
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .via(&relay.path)
        .tune(move |options| {
            options
                .with_pods(pods)
                .with_signer_retry_base(Duration::from_millis(50))
        })
        .run();
    bind(&node, &volume, &[]);
    let socket = runner_socket(&volume);
    std::fs::create_dir_all(socket.parent().expect("runner directory")).expect("runner dir");
    let _runner = ScriptedRunner::start(&socket, node.did).expect("runner");
    active(&node, &tenant_a());
    let a = tenant_a().public();
    let seeded = seed(&node, &volume.signer_admin, &tenant_a(), 0xa1, 0xb1);

    lifecycle(&node, &tenant_a(), "suspend");
    wait_for("the key disabled", ACT, || {
        member(&node, &a)["keys"] == "disabled"
    });
    // The resume's enable never reaches the signer, nor does the next
    // suspension's disable.
    relay.drop_next("/enable", 10_000);
    relay.drop_next("/disable", 10_000);
    lifecycle(&node, &tenant_a(), "resume");
    let enable_rev = node
        .store()
        .app_key(seeded.pk)
        .expect("read")
        .expect("key")
        .key_rev();
    lifecycle(&node, &tenant_a(), "suspend");

    // The delayed enable arrives at the signer now.
    let late = AdminClient::new(&volume.signer_admin)
        .enable(&seeded.pk, enable_rev)
        .expect("the late enable is applied: nothing newer reached the signer");
    assert_eq!(late.state, KeyState::Enabled, "the signer applied it");
    let view = member(&node, &a);
    assert_eq!(
        view["keys"], "disabling",
        "a confirmation below the key's revision is not a disable: {view}"
    );

    relay.clear();
    wait_for("the key re-disabled", ACT, || {
        let _ = readyz(&node);
        member(&node, &a)["keys"] == "disabled"
    });
    let (state, rev, windows) = signer_key(&volume.signer_admin, seeded.pk).expect("held");
    assert_eq!(state, KeyState::Disabled, "disabled at the signer");
    assert!(rev > enable_rev, "at a later revision than the enable");
    assert_eq!(windows, 0, "no window");
    match AdminClient::new(&volume.signer_admin).enable(&seeded.pk, enable_rev) {
        Err(SignerError::Refused { code, .. }) => {
            assert_eq!(code, "stale_revision", "the late enable is stale now");
        }
        other => panic!("a stale enable must be refused: {other:?}"),
    }
    assert_eq!(
        signer_key(&volume.signer_admin, seeded.pk).map(|k| k.0),
        Some(KeyState::Disabled),
        "still disabled"
    );
    node.stop();
}

/// E3b.26: resume enables only the keys disabled only by the suspension. A
/// key withdrawn before the suspension, and the key of an application
/// disabled during it, stay disabled at the store and the signer; a plain
/// installation's key is enabled again.
#[test]
fn e3b_26_resume_does_not_re_enable_a_withdrawn_or_application_disabled_key() {
    let work = WorkNode::start();
    let signer_admin = work.volume.signer_admin.clone();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    let plain = seed(&work.node, &signer_admin, &tenant_a(), 0xa2, 0xb2);
    let withdrawn = seed(&work.node, &signer_admin, &tenant_a(), 0xa2, 0xb3);
    let disabled = seed(&work.node, &signer_admin, &tenant_a(), 0xa3, 0xb4);
    let now = UnixTime::from_secs(work.node.now());
    work.node
        .store()
        .withdraw_installation(
            &mutation(a, "withdraw-b3", 0xb3, 4, now),
            &withdrawn.installation,
            ok,
        )
        .expect("withdraw");

    lifecycle(&work.node, &tenant_a(), "suspend");
    work.node
        .store()
        .disable_application(
            &mutation(admin().public(), "disable-a3", 0xa3, 5, now),
            &disabled.application,
            ok,
        )
        .expect("disable the application");
    lifecycle(&work.node, &tenant_a(), "resume");

    let store = work.node.store();
    let key = |pk| store.app_key(pk).expect("read").expect("key");
    assert!(key(plain.pk).is_enabled(), "the plain key is enabled again");
    let withdrawn_key = key(withdrawn.pk);
    assert!(
        !withdrawn_key.is_enabled(),
        "the withdrawn key stays disabled"
    );
    assert!(
        withdrawn_key.has_reason(KeyDisableReason::Withdrawal),
        "it keeps its withdrawal"
    );
    let disabled_key = key(disabled.pk);
    assert!(
        !disabled_key.is_enabled(),
        "the application's key stays disabled"
    );
    assert!(
        disabled_key.has_reason(KeyDisableReason::Application),
        "it keeps its application reason"
    );
    wait_for("the signer agrees", ACT, || {
        let _ = readyz(&work.node);
        signer_key(&signer_admin, plain.pk).map(|k| k.0) == Some(KeyState::Enabled)
            && signer_key(&signer_admin, withdrawn.pk).is_none_or(|k| k.0 != KeyState::Enabled)
            && signer_key(&signer_admin, disabled.pk).map(|k| k.0) != Some(KeyState::Enabled)
    });
}

/// Withdrawal, step by step (contract): the withdrawn installation's key is
/// destroyed at the signer once its disable is confirmed and no window is
/// open. After a restart the worker's full pass finds the withdrawn
/// installation and finishes it.
#[test]
fn e3b_22_a_withdrawn_installations_key_is_destroyed_once_its_disable_is_confirmed() {
    let work = WorkNode::start();
    let signer_admin = work.volume.signer_admin.clone();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa4, 0xb5);
    let now = UnixTime::from_secs(work.node.now());
    work.node
        .store()
        .withdraw_installation(
            &mutation(a, "withdraw-b5", 0xb5, 4, now),
            &seeded.installation,
            ok,
        )
        .expect("withdraw");

    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    node.stop();
    let pods = pods_with_work(&volume, pod.upstream());
    let restarted = WorkNode {
        node: Start::new(&volume, &pod)
            .tune(move |options| options.with_pods(pods))
            .run(),
        runner,
        pod,
        volume,
    };
    wait_for("the withdrawn key destroyed", ACT, || {
        let _ = readyz(&restarted.node);
        restarted
            .node
            .store()
            .app_key(seeded.pk)
            .expect("read")
            .is_some_and(|k| k.is_destroyed())
    });
    assert_eq!(
        signer_key(&signer_admin, seeded.pk),
        None,
        "the signer holds the key no more"
    );
    drop(restarted);
}

/// A revoked lease's signing window is closed by the enforcement worker,
/// so a signer restart after the resume does not reopen it (the bridge
/// reopens only the windows it still remembers).
#[test]
fn e3b_22_a_revoked_leases_window_is_closed_and_not_reopened_after_resume() {
    let mut work = WorkNode::start();
    let signer_admin = work.volume.signer_admin.clone();
    active(&work.node, &tenant_a());
    let a = tenant_a().public();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa5, 0xb6);
    let generation = generation_of(&work.node, a);
    let now = UnixTime::from_secs(work.node.now());
    let lease_hex = "c6".repeat(16);
    let job = "d6".repeat(16);
    let deadline = now.as_secs() + 3_600;
    {
        let mut store = work.node.store();
        store
            .create_job(
                &NewJob {
                    id: job.clone(),
                    installation: seeded.installation.clone(),
                    period: 1,
                },
                generation,
                Actor::System,
                now,
            )
            .expect("job");
        store
            .claim_lease(
                &job,
                &ClaimArgs {
                    lease: lease_hex,
                    secret_sha256: [7; 32],
                    deadline: UnixTime::from_secs(deadline),
                    now,
                    max_current: 4,
                    max_current_per_member: 4,
                },
            )
            .expect("claim");
    }
    let lease = stratum_signer::wire::LeaseId::from_bytes([0xc6; 16]);
    // The signer reads the real time: the window's `until` is an hour from
    // now there, as the lease's deadline is an hour from the node's now.
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_secs()
        + 3_600;
    work.node
        .handle()
        .open_app_window(&seeded.pk, lease, until)
        .expect("open the window");
    assert_eq!(
        signer_key(&signer_admin, seeded.pk).map(|k| k.2),
        Some(1),
        "one window open"
    );

    lifecycle(&work.node, &tenant_a(), "suspend");
    wait_for("the worker reached the runner", ACT, || {
        work.runner.calls().contains(&RunnerCall::StopOwner(a))
    });
    lifecycle(&work.node, &tenant_a(), "resume");
    wait_for("the key enabled again", ACT, || {
        signer_key(&signer_admin, seeded.pk).map(|k| k.0) == Some(KeyState::Enabled)
    });

    work.volume.stop_signer();
    work.volume.start_signer();
    wait_for("the bridge reconciled with the new signer", ACT, || {
        let ready = readyz(&work.node);
        ready.json()["signer"]["reachable"] == true
            && signer_key(&signer_admin, seeded.pk).map(|k| k.0) == Some(KeyState::Enabled)
    });
    let _ = readyz(&work.node);
    assert_eq!(
        signer_key(&signer_admin, seeded.pk).map(|k| k.2),
        Some(0),
        "the revoked lease's window was not reopened"
    );
}

/// E3b.35a (runner): `/readyz` reports the runner's reachability, boot
/// identifier, the tenant daemon's cgroup version and `live_restore`, and
/// the proxy's member; it is `degraded` while the runner is down. A node
/// without work reports neither member.
#[test]
fn e3b_35a_readyz_reports_the_runner_and_degrades_while_it_is_down() {
    let work = WorkNode::start();
    let info = crate::support::block_on(work.node.handle().runner_info())
        .expect("work")
        .expect("info");
    let ready = readyz(&work.node).json();
    assert_eq!(ready["runner"]["reachable"], true, "{ready}");
    assert_eq!(ready["runner"]["boot"], info.boot.to_hex(), "{ready}");
    assert_eq!(ready["runner"]["node_matches"], true, "{ready}");
    assert_eq!(ready["runner"]["cgroup_version"], 2, "{ready}");
    assert_eq!(ready["runner"]["live_restore"], false, "{ready}");
    assert!(ready["proxy"].is_object(), "the proxy is reported: {ready}");
    assert!(
        ready["proxy"].get("pod_auth_refused").is_some(),
        "with its count: {ready}"
    );

    work.runner.go_down();
    let resp = readyz(&work.node);
    let ready = resp.json();
    assert_eq!(resp.status, 503, "{ready}");
    assert_eq!(ready["status"], "degraded", "{ready}");
    assert_eq!(ready["runner"]["reachable"], false, "{ready}");
    assert_eq!(ready["runner"]["boot"], Value::Null, "{ready}");

    let (_volume, _pod, plain) = fresh();
    let ready = readyz(&plain).json();
    assert!(
        ready.get("runner").is_none(),
        "no runner member without work: {ready}"
    );
    assert!(
        ready.get("proxy").is_none(),
        "no proxy member without work: {ready}"
    );
    plain.stop();
}

/// Runs `stratumd verify-restore` against `target` and returns its
/// standard output.
fn cli_verify_restore(target: &Volume, node_did: &DidNostr, backup: &std::path::Path) -> String {
    let cli = std::process::Command::new(env!("CARGO_BIN_EXE_stratumd"))
        .args(["verify-restore", "--state-dir"])
        .arg(&target.state)
        .arg("--signer-admin-socket")
        .arg(&target.signer_admin)
        .arg("--expect-node-did")
        .arg(node_did.to_string())
        .arg("--backup")
        .arg(backup)
        .arg("--pod-data-dir")
        .arg(&target.pods)
        .output()
        .expect("run verify-restore");
    let stdout = String::from_utf8_lossy(&cli.stdout).into_owned();
    assert!(cli.status.success(), "verify-restore: {stdout}");
    stdout
}

/// Contract, Restore: `verify-restore` prints every installation with its
/// owner, state and key reasons, as the library reports it and as
/// `stratumd verify-restore` prints it.
#[test]
fn e3b_4a_verify_restore_prints_every_installation_with_owner_state_and_reasons() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let node = Start::new(&volume, &pod)
        .tune(|options| options.with_drain_timeout(Duration::from_secs(30)))
        .run();
    let (identity, recipient) = pq_identity();
    volume.set_signer_recipients(std::slice::from_ref(&recipient));
    bind(
        &node,
        &volume,
        &[json!({"path": "backup.age_recipients", "value": [recipient]})],
    );
    active(&node, &tenant_a());
    let a = tenant_a().public();
    let kept = seed(&node, &volume.signer_admin, &tenant_a(), 0xa6, 0xb7);
    let gone = seed(&node, &volume.signer_admin, &tenant_a(), 0xa6, 0xb8);
    let now = UnixTime::from_secs(node.now());
    node.store()
        .withdraw_installation(
            &mutation(a, "withdraw-b8", 0xb8, 4, now),
            &gone.installation,
            ok,
        )
        .expect("withdraw");
    // The key sync disables the withdrawn key before the backup checks the
    // keystore against the store.
    wait_for("keys settled", ACT, || readyz(&node).status == 200);

    let gate = GateSim::start(
        node.gate.clone(),
        GateMode::Drains {
            hold: Duration::ZERO,
        },
    );
    gate.wait_connected();
    let body = json!({"node": node.did.to_string(), "operation_id": crate::common::op("backup")});
    let created = node.admin_post(&admin(), "/api/v1/backup", body.to_string().as_bytes());
    assert_eq!(created.status, 200, "backup: {}", created.text());
    drop(gate);
    let backup = volume.backups.join(&listing(&volume.backups)[0]);
    let node_did = node.did;
    node.stop();
    drop(pod);

    let mut target = Volume::new_empty();
    let id_file = target.dir.path().join("identity");
    write_0600(&id_file, &identity);
    restore_with_pods(
        &backup,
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
    let verified = verify_restore_with_pods(
        &target.state,
        &target.signer_admin,
        &node_did,
        &backup,
        Some(&target.pods),
    )
    .expect("verify-restore");
    let records = &verified.installation_records;
    assert_eq!(records.len(), 2, "both installations: {records:?}");
    let by_id = |id: &str| {
        records
            .iter()
            .find(|r| r.installation_id == id)
            .expect("listed")
    };
    let active_record = by_id(&kept.installation);
    assert_eq!(active_record.owner, a, "owner");
    assert_eq!(active_record.state, "active", "state");
    assert_eq!(active_record.key, Some(kept.pk), "key");
    assert_eq!(active_record.reasons, vec!["restore".to_owned()], "reasons");
    let withdrawn_record = by_id(&gone.installation);
    assert_eq!(withdrawn_record.state, "withdrawn", "state");
    let mut reasons = withdrawn_record.reasons.clone();
    reasons.sort();
    assert_eq!(
        reasons,
        vec!["restore".to_owned(), "withdrawal".to_owned()],
        "reasons"
    );

    let stdout = cli_verify_restore(&target, &node_did, &backup);
    assert!(
        stdout.contains("installation records 2"),
        "stdout: {stdout}"
    );
    let line = format!(
        "installation-record {} application report 1.0.0 owner {a} generation {} state withdrawn key {} reasons {}",
        gone.installation,
        withdrawn_record.generation,
        gone.pk,
        withdrawn_record.reasons.join(",")
    );
    assert!(stdout.contains(&line), "stdout: {stdout}\nwanted: {line}");
}
