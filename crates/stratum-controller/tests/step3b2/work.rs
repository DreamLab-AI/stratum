//! Step 3b-2 tests of the work engine: scheduler, launch, results,
//! reconcile and the proxy's lease view (`work/{scheduler,launch,
//! reconcile,results,runner}.rs`, `api/proxy.rs`, `proxyview.rs`).
//!
//! **Owner: engineer E (Step 3b-2 wave 1).**
//!
//! Each node is a real `stratumd` with pods and work, the in-process
//! signer, `ScriptedRunner` on `runner.sock`, `ScriptedProxy` on
//! `proxy.sock` and the manual clock. Installations and keys are written
//! through the store, as the wave-0 wiring tests write them, because the
//! routes that make them belong to engineer D.
//!
//! Two clocks matter:
//! - The in-process signer reads the real time, and a window's `until` is
//!   the lease deadline on the node's clock. Every test therefore sets the
//!   node's manual clock to the real time once the member is active, before
//!   anything is claimed.
//! - Rule 3 counts from the controller's start on the real
//!   `CLOCK_MONOTONIC`, which the manual clock does not drive. Tests whose
//!   evidence is an absence in the runner's list wait for it in real time
//!   (about 31 s); the rules themselves are unit-tested over synthetic
//!   readings in `work::reconcile` and `proxyview`.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;
use stratum_node_core::{
    render_offered, ContainerGrant, DidNostr, EventId, ImageId, InstallationId, NostrSecretKey,
    OfferedGrant, Sha256Digest, UnixTime,
};
use stratum_signer::client::AdminClient;
use stratum_signer::wire::CreateKeyRequest;
use stratum_store::{
    action, Actor, ClaimArgs, Consent, GrantRecord, InstallationKey, JobState, KeyDisableReason,
    LeaseState, Mutation, NewApplication, NewInstallation, NewJob, OfferedContainer, ResultKind,
    Store, StoredResponse,
};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::proxy::{Outcome, ResultReport, MAX_RESULT_BYTES, RESULTS_PATH};
use stratum_work_wire::runner::{ClientError, ContainerEntry, ContainerState};
use stratum_work_wire::testing::{CreateBehaviour, RunnerCall, ScriptedProxy, ScriptedRunner};

use crate::common::{active, admin, send_unix, tenant_a, tenant_b, Node, Req, Start, ORIGIN};
use crate::support::{pods_with_work, WorkNode};

/// How long a test waits for a worker to act.
const ACT: Duration = Duration::from_secs(20);

/// Rule 3's margin after a start, plus room for a reconcile pass.
const AFTER_MARGIN: Duration = Duration::from_secs(34);

fn image() -> ImageId {
    ImageId::from_digest([0xab; 32])
}

fn real_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs()
}

/// Polls `check` every 100 ms until it holds or `timeout` passes.
fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Sleeps until `mark + after`.
fn sleep_until(mark: Instant, after: Duration) {
    if let Some(left) = (mark + after).checked_duration_since(Instant::now()) {
        std::thread::sleep(left);
    }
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

fn grants() -> Vec<ContainerGrant> {
    serde_json::from_value(json!([
        {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]}
    ]))
    .expect("grant")
}

/// A valid manifest for the scripted image, with a 300 s timeout.
fn manifest() -> String {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": image().as_str(),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]}
        ],
        "workspace": "none",
        "max_body_bytes": 65536,
        "limits": {"memory_bytes": 268_435_456, "timeout_secs": 300}
    })
    .to_string()
}

/// An `active` installation with a key the signer made and enabled.
struct Seeded {
    installation: String,
    pk: DidNostr,
    owner: DidNostr,
    generation: u64,
}

/// Writes, through the store, an approved application `[app; 16]` (once)
/// with a valid manifest, an `active` installation of `owner` tagged `tag`
/// with schedule `schedule_secs`, a key made by the signer at
/// `signer_admin`, consented, enabled and confirmed at the signer.
fn seed(
    node: &Node,
    signer_admin: &PathBuf,
    owner: &NostrSecretKey,
    app: u8,
    tag: u8,
    schedule_secs: u64,
) -> Seeded {
    let owner = owner.public();
    let now = UnixTime::from_secs(node.now());
    let application = format!("{app:02x}").repeat(16);
    let installation = format!("{tag:02x}").repeat(16);
    let mut store = node.store();
    let generation = store
        .member(owner)
        .expect("read")
        .expect("member")
        .generation();
    if store.application(&application).expect("read").is_none() {
        store
            .approve_application(
                &mutation(admin().public(), &format!("approve-{app}"), app, 1, now),
                &NewApplication {
                    id: application.clone(),
                    name: "report".to_owned(),
                    version: "1.0.0".to_owned(),
                    image_id: image().as_str().to_owned(),
                    manifest_json: manifest(),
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
                application,
                schedule_secs,
                workspace_mode: stratum_store::WorkspaceMode::None,
                calendar: None,
            },
            &stratum_store::InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create installation");
    let pk = key_and_consent(
        &mut store,
        signer_admin,
        &installation,
        owner,
        generation,
        tag,
        now,
    );
    Seeded {
        installation,
        pk,
        owner,
        generation,
    }
}

/// Has the signer make `installation`'s key, attaches it with the offered
/// grant, records the consent, and enables and confirms the key.
fn key_and_consent(
    store: &mut Store,
    signer_admin: &PathBuf,
    installation: &str,
    owner: DidNostr,
    generation: u64,
    tag: u8,
    now: UnixTime,
) -> DidNostr {
    let signer = AdminClient::new(signer_admin);
    let created = signer
        .create_key(&CreateKeyRequest {
            installation: installation.to_owned(),
            owner,
            generation,
            origin: ORIGIN.to_owned(),
        })
        .expect("the signer makes the key");
    let offered: Vec<OfferedContainer> = render_offered(&created.pk, &owner, &grants())
        .containers
        .into_iter()
        .map(|c| OfferedContainer {
            path: c.path.as_str().to_owned(),
            turtle: c.turtle,
            sha256: *c.sha256.as_bytes(),
        })
        .collect();
    store
        .attach_installation_key(
            installation,
            &InstallationKey {
                pk: created.pk,
                origin: ORIGIN.to_owned(),
            },
            &offered,
            now,
        )
        .expect("attach");
    let rows = store.grant_records(installation).expect("rows");
    let consented = store
        .consent_installation(
            &mutation(owner, &format!("consent-{tag}"), tag, 3, now),
            installation,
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
    let answer = signer
        .enable(&created.pk, value.key.key_rev())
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
    created.pk
}

/// A job for `period` of `seeded`'s installation, made as the member's
/// `run` would (the store's `create_job`), and a scheduler wake through
/// the next tick.
fn job(node: &Node, seeded: &Seeded, period: u64) -> String {
    let id = format!("{:032x}", 0xf000_0000_u64 + period);
    node.store()
        .create_job(
            &NewJob {
                id: id.clone(),
                installation: seeded.installation.clone(),
                period,
            },
            seeded.generation,
            Actor::System,
            UnixTime::from_secs(node.now()),
        )
        .expect("job");
    id
}

/// A work node with tenant A active, the image known to the runner and the
/// clock at the real time.
fn work_node() -> WorkNode {
    let work = WorkNode::start();
    active(&work.node, &tenant_a());
    work.runner.add_image(image(), Vec::new());
    work.node.clock.set(real_now());
    work
}

fn leases_of(store: &Store, job: &str) -> Vec<stratum_store::Lease> {
    store.leases_of_job(job).expect("leases")
}

fn the_lease(node: &Node, job: &str) -> Option<stratum_store::Lease> {
    leases_of(&node.store(), job).into_iter().last()
}

fn job_state(node: &Node, job: &str) -> stratum_store::Job {
    node.store().job(job).expect("read").expect("job")
}

fn creates(runner: &ScriptedRunner) -> Vec<stratum_work_wire::testing::RecordedCreate> {
    runner
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            RunnerCall::Create(create) => Some(create),
            _ => None,
        })
        .collect()
}

fn windows(signer_admin: &PathBuf, pk: DidNostr) -> u32 {
    AdminClient::new(signer_admin)
        .list_keys()
        .expect("list keys")
        .keys
        .into_iter()
        .find(|k| k.pk == pk)
        .map_or(0, |k| k.windows)
}

fn audit_count(node: &Node, name: &str) -> usize {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .iter()
        .filter(|e| e.record().action() == name)
        .count()
}

/// Polls twice, so the second poll reports the revision the first got.
fn hold(proxy: &mut ScriptedProxy) {
    proxy.poll(0).expect("first poll");
    proxy.poll(0).expect("second poll");
}

/// Waits until `lease` of `job` is started, polling the proxy so that it
/// holds every lease the view lists.
fn until_started(work: &WorkNode, proxy: &mut ScriptedProxy, job: &str) -> stratum_store::Lease {
    let mut found = None;
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        found = the_lease(&work.node, job).filter(|l| l.state() == LeaseState::Started);
        found.is_some()
    });
    found.expect("started")
}

/// A `created` result for `lease` naming `resource`, a path in tenant
/// A's pod relative to its root (`reports/` is the container the test
/// manifest grants with write access).
fn report(lease: LeaseId, resource: &str) -> ResultReport {
    report_naming(
        lease,
        &format!("/pods/{}/{resource}", tenant_a().public().to_hex()),
    )
}

/// A `created` result for `lease` naming `resource` exactly as given.
fn report_naming(lease: LeaseId, resource: &str) -> ResultReport {
    ResultReport {
        length: Some(12),
        lease,
        outcome: Outcome::Created,
        resource: Some(resource.to_owned()),
        sha256: Some(Sha256Digest::of(b"listing body")),
    }
}

fn refused_status(err: &ClientError) -> Option<u16> {
    match err {
        ClientError::Refused { status, .. } => Some(*status),
        _ => None,
    }
}

// --------------------------------------------------------------- tests

/// E3b.12 (controller half), E3b.18 (store idempotency), E3b.19, E3b.23
/// (launch side): a job runs the whole launch. The create happens only
/// after the proxy holds the lease; it carries the secret whose hash the
/// lease stores (never the secret elsewhere), `not_after`, the limits and
/// the environment names; the window is open; `started` records the
/// container. The result is recorded once: the identical body again answers
/// the same bytes, a different one 409, and there is exactly one
/// `job.succeeded`.
#[test]
fn e3b_18_a_job_launches_after_the_proxy_holds_it_and_its_result_is_recorded_once() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa1, 0xb1, 0);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let job = job(&work.node, &seeded, 7);

    wait_for("the claim", ACT, || the_lease(&work.node, &job).is_some());
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        creates(&work.runner).is_empty(),
        "no create before the proxy holds the lease"
    );
    let lease = until_started(&work, &mut proxy, &job);
    let lease_id: LeaseId = lease.id().parse().expect("lease id");

    let calls = creates(&work.runner);
    assert_eq!(calls.len(), 1, "one create");
    let create = &calls[0];
    assert_eq!(create.lease, lease_id);
    assert_eq!(
        create.secret_sha256,
        lease.secret_sha256(),
        "the secret matches its hash"
    );
    assert_eq!(create.owner, seeded.owner);
    assert_eq!(create.period, 7);
    assert_eq!(create.limits.memory_bytes, 268_435_456);
    assert_eq!(create.lease_deadline, lease.deadline());
    assert!(!create.workspace);
    assert!(create
        .env_names
        .iter()
        .any(|name| name == "STRATUM_LEASE_SECRET"));
    assert_eq!(
        lease.deadline().as_secs(),
        lease.claimed_at().as_secs() + 300,
        "deadline = claim time + timeout"
    );
    assert!(lease.container_name().is_some());
    assert_eq!(windows(&signer_admin, seeded.pk), 1, "the window is open");
    let view = proxy.last_view().expect("a view").clone();
    let listed = view
        .leases
        .iter()
        .find(|l| l.lease == lease_id)
        .expect("listed");
    assert_eq!(listed.max_body_bytes, 65536);
    assert_eq!(listed.secret_sha256.as_bytes(), &lease.secret_sha256());

    let first = proxy
        .report(&report(lease_id, "reports/x-7.json"))
        .expect("the result is recorded");
    assert_eq!(first.state, stratum_node_core::JobState::Succeeded);
    let again = proxy
        .report(&report(lease_id, "reports/x-7.json"))
        .expect("an identical resubmission answers the stored acknowledgement");
    assert_eq!(again, first);
    let other = proxy
        .report(&report(lease_id, "reports/other.json"))
        .expect_err("a different body is refused");
    assert_eq!(refused_status(&other), Some(409));
    assert_eq!(audit_count(&work.node, action::JOB_SUCCEEDED), 1);
    assert_eq!(job_state(&work.node, &job).state(), JobState::Succeeded);

    // The ended lease stays in the view for the result route only.
    let view = proxy.poll(0).expect("poll");
    let ended = view
        .leases
        .iter()
        .find(|l| l.lease == lease_id)
        .expect("still listed");
    assert_eq!(
        serde_json::to_value(ended.state).expect("state"),
        json!("ended")
    );
    work.node.clock.advance(301);
    let view = proxy.poll(0).expect("poll");
    assert!(
        view.leases.iter().all(|l| l.lease != lease_id),
        "an ended lease leaves the view after 300 s"
    );
}

/// E3b.18, hostile job (older finding): the `resource` a job reports is
/// recorded only when it is a pod path of at most 1024 bytes in the lease
/// owner's pod, inside a container the lease's grant allows writing.
/// Anything else is 400, the refusal for a result whose fields do not fit;
/// nothing is stored or audited, the lease stays `started` and the job
/// `running`, and the job can still report a true result.
#[test]
fn e3b_18_a_result_naming_a_resource_the_lease_may_not_write_is_400_and_stores_nothing() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xd1, 0xe1, 0);
    active(&work.node, &tenant_b());
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let job = job(&work.node, &seeded, 7);
    let lease = until_started(&work, &mut proxy, &job);
    let lease_id: LeaseId = lease.id().parse().expect("lease id");
    let own = tenant_a().public().to_hex();
    let other = tenant_b().public().to_hex();

    let before = work.node.audit_len();
    for (resource, why) in [
        ("reports/x-7.json".to_owned(), "not a pod path"),
        (
            format!("/pods/{other}/reports/x-7.json"),
            "another member's pod",
        ),
        (
            format!("/pods/{own}/private/x-7.json"),
            "a container the installation was not granted",
        ),
        (format!("/pods/{own}/x-7.json"), "outside every container"),
        (format!("/pods/{own}/reports/"), "a container"),
        (
            format!("/pods/{own}/reports/x-7.json.acl"),
            "an access-control resource",
        ),
        (
            format!("/pods/{own}/reports/../profile/card"),
            "a dot segment",
        ),
        (
            format!("/pods/{own}/reports/{}", "x".repeat(1024)),
            "longer than 1024 bytes",
        ),
    ] {
        let refused = proxy
            .report(&report_naming(lease_id, &resource))
            .expect_err(why);
        assert_eq!(refused_status(&refused), Some(400), "{why}");
    }
    assert_eq!(work.node.audit_len(), before, "nothing was audited");
    let stored = job_state(&work.node, &job);
    assert_eq!(stored.state(), JobState::Running, "the job still runs");
    assert_eq!(stored.result_resource(), None, "no resource was stored");
    assert_eq!(
        the_lease(&work.node, &job).map(|l| l.state()),
        Some(LeaseState::Started),
        "the lease is still started"
    );

    let recorded = proxy
        .report(&report(lease_id, "reports/x-7.json"))
        .expect("a resource inside the write grant is recorded");
    assert_eq!(recorded.state, stratum_node_core::JobState::Succeeded);
    assert_eq!(
        job_state(&work.node, &job).result_resource(),
        Some(format!("/pods/{own}/reports/x-7.json").as_str()),
        "as reported"
    );
    assert_eq!(audit_count(&work.node, action::JOB_SUCCEEDED), 1);
}

/// The result route's refusals: an unknown lease 409, a malformed body
/// 400, a body over 64 KiB 413. Nothing is written.
#[test]
fn e3b_18_the_result_route_refuses_unknown_leases_and_malformed_or_oversized_bodies() {
    let work = work_node();
    let before = work.node.audit_len();
    let proxy = work.scripted_proxy(1);
    let unknown = proxy
        .report(&report(LeaseId::from_bytes([3; 16]), "reports/a.json"))
        .expect_err("unknown lease");
    assert_eq!(refused_status(&unknown), Some(409));
    let socket = work.proxy_socket();
    let malformed = send_unix(&socket, &Req::post(RESULTS_PATH, b"{\"lease\":1}"));
    assert_eq!(malformed.status, 400);
    let big = vec![b' '; MAX_RESULT_BYTES + 1];
    let oversized = send_unix(&socket, &Req::post(RESULTS_PATH, &big));
    assert_eq!(oversized.status, 413);
    assert_eq!(work.node.audit_len(), before, "nothing written");
}

/// E3b.12 (controller half): the newest proxy boot wins and the replaced
/// one is refused; a parked poll is answered as soon as the view changes;
/// `/readyz` reports the proxy reachable and its `pod_auth_refused` count.
#[test]
fn e3b_12_the_newest_proxy_wins_a_parked_poll_wakes_on_a_change_and_readyz_reports_it() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa2, 0xb2, 0);
    let mut first = work.scripted_proxy(1);
    first.poll(0).expect("boot 1 polls");
    let mut second = work.scripted_proxy(2);
    second.set_pod_auth_refused(3);
    let held = second.poll(0).expect("boot 2 takes over");
    let replaced = first.poll(0).expect_err("boot 1 is refused");
    assert_eq!(refused_status(&replaced), Some(409));

    let ready = work.node.admin(Req::get("/readyz")).json();
    assert_eq!(ready["proxy"]["reachable"], true);
    assert_eq!(ready["proxy"]["pod_auth_refused"], 3);

    let parked = std::thread::spawn(move || {
        let started = Instant::now();
        let view = second.poll(30).expect("the parked poll is answered");
        (started.elapsed(), view)
    });
    std::thread::sleep(Duration::from_millis(500));
    let job = job(&work.node, &seeded, 1);
    let (waited, view) = parked.join().expect("thread");
    assert!(
        waited < Duration::from_secs(10),
        "woken by the claim, not the wait"
    );
    assert!(view.rev > held.rev);
    let lease = the_lease(&work.node, &job).expect("claimed");
    assert!(view.leases.iter().any(|l| l.lease.to_hex() == lease.id()));
}

/// E3b.23 (launch side), plan risk 3: a lease that stops being launchable
/// while its create is in flight gets no window and is never `started`:
/// the re-check under the owner lock after the create sees it.
#[test]
fn e3b_23_a_lease_no_longer_launchable_after_its_create_gets_no_window_and_no_start() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa3, 0xb3, 0);
    let mut proxy = work.scripted_proxy(1);
    work.runner
        .set_create(CreateBehaviour::Hang(Duration::from_secs(3)));
    let job = job(&work.node, &seeded, 1);
    wait_for("the claim", ACT, || the_lease(&work.node, &job).is_some());
    hold(&mut proxy);
    wait_for("the create sent", ACT, || !creates(&work.runner).is_empty());
    work.node
        .store()
        .disable_app_key(
            Actor::System,
            seeded.pk,
            seeded.generation,
            KeyDisableReason::Restore,
            None,
            UnixTime::from_secs(work.node.now()),
        )
        .expect("disable the key in the store");
    std::thread::sleep(Duration::from_secs(6));
    let lease = the_lease(&work.node, &job).expect("lease");
    assert_ne!(lease.state(), LeaseState::Started, "never started");
    assert_eq!(audit_count(&work.node, action::LEASE_STARTED), 0);
    assert_eq!(windows(&signer_admin, seeded.pk), 0, "no window was opened");
}

/// E3b.19: a container that exits without a result ends the lease (exit
/// code recorded), the job backs off 30 s, and the container is removed
/// once its exit code is read. The next attempt waits for the backoff and
/// for the earlier container shown stopped and its window closed, which
/// rule 3 lets a list prove only 30 s after the start.
#[test]
fn e3b_19_an_exit_without_a_result_backs_off_and_the_next_attempt_follows() {
    let mark = Instant::now();
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa4, 0xb4, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    let lease = until_started(&work, &mut proxy, &job);
    let lease_id: LeaseId = lease.id().parse().expect("lease id");
    assert!(work.runner.exit(&lease_id, 3));
    wait_for("the lease ended", ACT, || {
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Ended)
    });
    let after = job_state(&work.node, &job);
    assert_eq!(after.state(), JobState::Pending);
    assert_eq!(after.attempts(), 1);
    assert_eq!(after.exit_code(), Some(3));
    let eligible = after.next_eligible_at().expect("backoff").as_secs();
    assert!(eligible >= work.node.now() + 29, "30 s backoff");
    wait_for("the exited container removed", ACT, || {
        work.runner.containers().iter().all(|c| c.lease != lease_id)
    });

    work.node.clock.advance(31);
    sleep_until(mark, AFTER_MARGIN);
    wait_for("the second attempt claimed", ACT, || {
        leases_of(&work.node.store(), &job).len() == 2
    });
    let second = until_started(&work, &mut proxy, &job);
    assert_eq!(second.attempt(), 2);
    assert_eq!(
        windows(&signer_admin, seeded.pk),
        1,
        "only the new window is open"
    );
}

/// E3b.19: a lease past its deadline expires; the job goes back to
/// `pending` with the attempt counted, in one transaction, and the lease
/// leaves the view.
#[test]
fn e3b_19_a_lease_past_its_deadline_expires_and_the_job_backs_off() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa5, 0xb5, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    let lease = until_started(&work, &mut proxy, &job);
    work.node.clock.advance(301);
    wait_for("the lease expired", ACT, || {
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Expired)
    });
    let after = job_state(&work.node, &job);
    assert_eq!(after.state(), JobState::Pending);
    assert_eq!(after.attempts(), 1);
    let view = proxy.poll(0).expect("poll");
    assert!(view.leases.iter().all(|l| l.lease.to_hex() != lease.id()));
}

/// E3b.20, as Step 4f changed it (`docs/expectations/step-4f.md`, SJ40):
/// several ended periods give one job for the latest and one
/// `schedule.missed` record for the rest, with no `skipped` row each;
/// while that job is in progress the next ended period makes no job; and
/// its job follows once the first has ended.
#[test]
fn e3b_20_the_latest_ended_period_runs_and_the_next_waits_for_it() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa6, 0xb6, 300);
    let mut proxy = work.scripted_proxy(1);
    proxy.poll(0).expect("the proxy polls");
    let jobs = |node: &Node| node.store().jobs_of(&seeded.installation).expect("jobs");
    let activated = node_activation(&work.node, &seeded);
    let anchor = activated - activated % 300;
    // Move to 10 s past the end of period 3: periods 0 to 3 have ended.
    work.node.clock.set(anchor + 4 * 300 + 10);
    wait_for("the period job", ACT, || !jobs(&work.node).is_empty());
    std::thread::sleep(Duration::from_secs(2));
    let all = jobs(&work.node);
    assert_eq!(all.len(), 1, "one job, for the latest ended period");
    assert_eq!(all[0].period(), 3, "the latest runs");
    assert_eq!(
        audit_count(&work.node, action::JOB_SKIPPED),
        0,
        "no row for a passed-over period"
    );
    let missed: Vec<_> = work
        .node
        .store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .iter()
        .filter(|e| e.record().action() == action::SCHEDULE_MISSED)
        .map(|e| e.record().detail().clone())
        .collect();
    assert_eq!(missed.len(), 1, "one record for the three passed over");
    assert_eq!(missed[0]["count"], "3", "count");
    assert_eq!(missed[0]["first_period"], "0", "first period");
    assert_eq!(missed[0]["last_period"], "2", "last period");
    assert_eq!(missed[0]["reason"], "downtime", "reason");
    assert_eq!(missed[0]["target"], seeded.installation, "the installation");

    // Period 4 ends while the job of period 3 is running: no job is made
    // for it. (The lease runs until 300 s after its claim, so the clock
    // stops short of that.)
    let first = all[0].id().to_owned();
    let lease = until_started(&work, &mut proxy, &first);
    work.node.clock.set(anchor + 5 * 300);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        jobs(&work.node).len(),
        1,
        "no job behind the one in progress"
    );

    // It ends: the job of period 4 follows, and nothing was passed over.
    let lease_id: LeaseId = lease.id().parse().expect("lease id");
    proxy
        .report(&report(lease_id, "reports/x-3.json"))
        .expect("the result is recorded");
    wait_for("the next period's job", ACT, || {
        jobs(&work.node).iter().any(|j| j.period() == 4)
    });
    assert_eq!(jobs(&work.node).len(), 2, "two jobs, one after the other");
    assert_eq!(
        audit_count(&work.node, action::SCHEDULE_MISSED),
        1,
        "no second record"
    );
}

/// The activation time of `seeded`'s installation.
fn node_activation(node: &Node, seeded: &Seeded) -> u64 {
    node.store()
        .installation(&seeded.installation)
        .expect("read")
        .expect("installation")
        .activated_at()
        .expect("activated")
        .as_secs()
}

/// `runner.max_concurrent_jobs` (default 4) is counted from current leases
/// at claim: five eligible jobs give four claims while none can start.
///
/// Repaired for Step 4f (SJ18, SJ19; `docs/expectations/step-4f.md`,
/// "Changes to earlier contracts"). The five jobs were five periods of one
/// installation of one member, which no longer run together: an
/// installation holds one current lease, and a member two by default. They
/// are now one job each of five installations, with
/// `runner.max_concurrent_jobs_per_tenant` raised above the node's bound,
/// so that the node's bound is still the one this test meets.
#[test]
fn e3b_19_max_concurrent_jobs_bounds_the_claims() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    apply_config(
        &work.node,
        &json!([{"path": "runner.max_concurrent_jobs_per_tenant", "value": 8}]),
    );
    for n in 0..5_u8 {
        let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa7, 0xb0 + n, 0);
        job(&work.node, &seeded, u64::from(n) + 1);
    }
    wait_for("four claims", ACT, || {
        work.node.store().current_lease_count().expect("count") == 4
    });
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(work.node.store().current_lease_count().expect("count"), 4);
}

/// Plan §2.3: a runner that answers for another node is never used.
#[test]
fn e3b_14_a_runner_for_another_node_is_not_used() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa8, 0xb8, 0);
    work.runner.set_node(tenant_b().public());
    let job = job(&work.node, &seeded, 1);
    std::thread::sleep(Duration::from_secs(4));
    assert!(the_lease(&work.node, &job).is_none(), "nothing claimed");
    assert_eq!(job_state(&work.node, &job).state(), JobState::Pending);
    let ready = work.node.admin(Req::get("/readyz")).json();
    assert_eq!(ready["runner"]["node_matches"], false);
}

/// E3b.15 (controller half): `limits_verified: false` fails the attempt,
/// counted; the lease never starts.
#[test]
fn e3b_15_limits_not_applied_fail_the_attempt() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xa9, 0xb9, 0);
    work.runner.set_create(CreateBehaviour::LimitsNotVerified);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the attempt failed", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Expired)
    });
    let after = job_state(&work.node, &job);
    assert_eq!(after.attempts(), 1, "counted");
    assert_eq!(audit_count(&work.node, action::LEASE_STARTED), 0);
    assert_eq!(windows(&signer_admin, seeded.pk), 0);
    // The attempt, its record and the member's view name the outcome.
    assert_eq!(after.outcome(), Some(ResultKind::LimitsNotApplied));
    let causes = audit_details(&work.node, action::LEASE_EXPIRED, "cause");
    assert_eq!(causes, vec!["limits_not_applied".to_owned()]);
    let jobs = member_jobs(&work.node, &seeded);
    assert_eq!(jobs["jobs"][0]["job"], job.as_str());
    assert_eq!(jobs["jobs"][0]["outcome"], "limits_not_applied");
    assert_eq!(jobs["jobs"][0]["attempts"], 1);
}

/// Issue 129: a held create is released once, and only after the signing
/// window is open; the lease then starts as it does without the gate.
#[test]
fn g129_a_held_create_is_released_only_after_the_window_opens() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xaa, 0xba, 0);
    work.runner.set_create(CreateBehaviour::Held);
    let at_release = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    {
        let seen = std::sync::Arc::clone(&at_release);
        let admin_socket = signer_admin.clone();
        let pk = seeded.pk;
        work.runner.on_release(move |_lease| {
            seen.lock().expect("lock").push(windows(&admin_socket, pk));
        });
    }
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Started)
    });
    // `started` is recorded before the release is sent, so the release may
    // still be on its way when the lease first reads as started.
    wait_for("the release was sent", ACT, || {
        !at_release.lock().expect("lock").is_empty()
    });
    assert_eq!(
        *at_release.lock().expect("lock"),
        vec![1],
        "one release, with the window already open"
    );
    let calls = work.runner.calls();
    let create = calls
        .iter()
        .position(|call| matches!(call, RunnerCall::Create(_)))
        .expect("a create");
    let release = calls
        .iter()
        .position(|call| matches!(call, RunnerCall::Release(_)))
        .expect("a release");
    assert!(create < release, "created, then released: {calls:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|call| matches!(call, RunnerCall::Release(_)))
            .count(),
        1,
        "released once"
    );
    assert_eq!(
        windows(&signer_admin, seeded.pk),
        1,
        "the window stays open"
    );
}

/// The number of release calls the scripted runner has recorded.
fn releases(work: &WorkNode) -> usize {
    work.runner
        .calls()
        .iter()
        .filter(|call| matches!(call, RunnerCall::Release(_)))
        .count()
}

/// Issue 129: a release whose outcome is unknown (here a 503) is sent once
/// under the lock; the reconcile sends it again while the runner lists the
/// container as held. The payload is never stopped on the strength of an
/// answer that did not arrive.
#[test]
fn g129_a_release_with_an_unknown_outcome_is_sent_again() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xab, 0xbb, 0);
    work.runner.set_create(CreateBehaviour::Held);
    work.runner.fail_first_releases(1);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Started)
    });
    wait_for("the release was sent again", ACT, || {
        let _ = proxy.poll(0);
        releases(&work) >= 2
    });
    assert_eq!(releases(&work), 2, "one failed, one answered");
    assert!(
        !work
            .runner
            .calls()
            .iter()
            .any(|call| matches!(call, RunnerCall::Stop(_))),
        "nothing was stopped"
    );
    assert_eq!(
        windows(&signer_admin, seeded.pk),
        1,
        "the window stays open"
    );
    assert_eq!(audit_count(&work.node, action::LEASE_EXPIRED), 0);
}

/// Issue 129: a release that never gets a definite answer leaves the lease
/// started with its window open, so a result that was released can still be
/// signed. It is not stopped, not expired as a lost claim and not retried as
/// a new job; the reconcile keeps sending the release.
#[test]
fn g129_a_release_that_stays_unknown_keeps_the_lease_started_and_the_window_open() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xac, 0xbc, 0);
    work.runner.set_create(CreateBehaviour::Held);
    work.runner.fail_releases();
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Started)
    });
    wait_for("the release was sent more than once", ACT, || {
        let _ = proxy.poll(0);
        releases(&work) >= 3
    });
    assert!(
        releases(&work) >= 3,
        "the launch sends one release and the reconcile sends it again on each pass while the outcome stays unknown, so the count only grows"
    );
    assert_eq!(windows(&signer_admin, seeded.pk), 1, "the window is open");
    assert!(
        !work
            .runner
            .calls()
            .iter()
            .any(|call| matches!(call, RunnerCall::Stop(_))),
        "the container was not stopped"
    );
    assert_eq!(audit_count(&work.node, action::LEASE_EXPIRED), 0);
    assert_eq!(audit_count(&work.node, action::LEASE_STARTED), 1);
}

/// Issue 129 (restart): the controller dies after recording `started` and
/// before a release that took effect; the new process finds a started lease
/// and a held running container, sends the release, and the payload is
/// released once: the lease is neither expired nor retried.
#[test]
fn g129_a_restarted_controller_releases_a_started_lease_whose_container_is_held() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xaf, 0xbf, 0);
    work.runner.set_create(CreateBehaviour::Held);
    work.runner.fail_releases();
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Started)
    });
    assert!(
        work.runner.containers().iter().all(|c| c.held),
        "the container is still held"
    );
    let work = restart(work);
    work.runner.allow_releases();
    wait_for("the container was released", ACT, || {
        work.runner.containers().iter().all(|c| !c.held)
    });
    assert!(
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Started),
        "still started"
    );
    assert_eq!(audit_count(&work.node, action::LEASE_EXPIRED), 0);
    assert_eq!(
        work.runner
            .calls()
            .iter()
            .filter(|call| matches!(call, RunnerCall::Create(_)))
            .count(),
        1,
        "one create: nothing runs twice"
    );
}

/// Issue 129: a definite refusal of the release (409) means nothing ran.
/// The lease was recorded as started first, so a controller that dies
/// between the release and the record cannot lose a running payload; the
/// window is closed and the held container is stopped.
#[test]
fn g129_a_refused_release_closes_the_window_and_stops_the_held_container() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xad, 0xbd, 0);
    work.runner.set_create(CreateBehaviour::Held);
    work.runner.refuse_releases();
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the container was stopped", ACT, || {
        let _ = proxy.poll(0);
        work.runner
            .calls()
            .iter()
            .any(|call| matches!(call, RunnerCall::Stop(_)))
    });
    wait_for("the lease ended without a result", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &job).is_some_and(|l| l.state() != LeaseState::Started)
    });
    assert_eq!(job_state(&work.node, &job).attempts(), 1, "counted once");
    assert_eq!(releases(&work), 1, "a definite answer is not retried");
    assert_eq!(
        audit_count(&work.node, action::LEASE_STARTED),
        1,
        "started was recorded before the release"
    );
    assert_eq!(windows(&signer_admin, seeded.pk), 0, "the window is closed");
    assert_eq!(
        audit_details(&work.node, action::LEASE_EXPIRED, "cause"),
        Vec::<String>::new(),
        "not expired as a claim lost"
    );
    assert!(the_lease(&work.node, &job).is_some());
}

/// Scripts a refused release and failing stops, launches a held job and
/// waits for the first stop attempt. Returns the node, the job and the
/// signer admin socket.
fn refused_with_failing_stops() -> (WorkNode, String, PathBuf, DidNostr) {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xb0, 0xc0, 0);
    work.runner.set_create(CreateBehaviour::Held);
    work.runner.refuse_releases();
    work.runner.fail_stops();
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the first stop was tried", ACT, || {
        let _ = proxy.poll(0);
        work.runner
            .calls()
            .iter()
            .any(|call| matches!(call, RunnerCall::Stop(_)))
    });
    (work, job, signer_admin, seeded.pk)
}

/// Waits until no container may run, then checks what a refused release
/// followed by a failed stop must leave behind.
fn assert_refusal_settled(work: &WorkNode, job: &str, signer_admin: &PathBuf, pk: DidNostr) {
    // With no current lease only the full pass sees the container, and it
    // runs at least every 30 s, so wait longer than that.
    wait_for(
        "the held container was stopped",
        Duration::from_secs(45),
        || work.runner.containers().iter().all(|c| !c.state.may_run()),
    );
    assert_eq!(releases(work), 1, "exactly one release was ever sent");
    assert_eq!(windows(signer_admin, pk), 0, "the window is closed");
    assert!(
        the_lease(&work.node, job).is_some_and(|l| l.state() != LeaseState::Started),
        "the lease is no longer started"
    );
    assert_eq!(job_state(&work.node, job).attempts(), 1, "counted once");
}

/// Issue 129: a refused release whose stop then fails must not be released
/// by a later pass once the refusal's cause has cleared. The lease is ended
/// first, so the reconcile stops the container instead of releasing it.
#[test]
fn g129_a_refused_release_is_not_resent_when_the_stop_fails() {
    let (work, job, signer_admin, pk) = refused_with_failing_stops();
    work.runner.allow_releases();
    work.runner.allow_stops();
    assert_refusal_settled(&work, &job, &signer_admin, pk);
}

/// Issue 129 (restart): the same, across a controller restart between the
/// failed stop and the lifting of the refusal.
#[test]
fn g129_a_refused_release_is_not_resent_after_a_restart_when_the_stop_failed() {
    let (work, job, signer_admin, pk) = refused_with_failing_stops();
    let work = restart(work);
    work.runner.allow_releases();
    work.runner.allow_stops();
    assert_refusal_settled(&work, &job, &signer_admin, pk);
}

/// Issue 129: a create answered for a container that was released and has
/// already exited is a started lease, not `limits_not_applied`.
#[test]
fn g129_an_exited_released_container_is_recorded_as_started() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xae, 0xbe, 0);
    work.runner.set_create(CreateBehaviour::ReleasedExited);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the lease started", ACT, || {
        let _ = proxy.poll(0);
        audit_count(&work.node, action::LEASE_STARTED) == 1
    });
    assert!(
        !audit_details(&work.node, action::LEASE_EXPIRED, "cause")
            .contains(&"limits_not_applied".to_owned()),
        "no limits failure"
    );
    assert_eq!(releases(&work), 0, "nothing to release");
    assert!(the_lease(&work.node, &job).is_some());
}

/// The values of `key` in every audit record named `name`, oldest first.
fn audit_details(node: &Node, name: &str, key: &str) -> Vec<String> {
    node.store()
        .audit_entries(0, 1_000_000)
        .expect("audit")
        .iter()
        .filter(|e| e.record().action() == name)
        .map(|e| e.record().detail().get(key).cloned().unwrap_or_default())
        .collect()
}

/// The member's `GET /api/v1/installations/{id}/jobs`.
fn member_jobs(node: &Node, seeded: &Seeded) -> serde_json::Value {
    let path = format!("/api/v1/installations/{}/jobs", seeded.installation);
    let r = node.tenant(&node.tenant_req(&tenant_a(), "GET", &path, None));
    assert_eq!(r.status, 200, "jobs: {}", r.text());
    r.json()
}

/// Applies configuration `changes` on the head revision.
fn apply_config(node: &Node, changes: &serde_json::Value) {
    let head = node.admin_get(&admin(), "/api/v1/config").json()["head_revision"]
        .as_u64()
        .expect("head");
    let body = json!({
        "node": node.did.to_string(),
        "operation_id": crate::common::op("apply"),
        "base_revision": head,
        "changes": changes,
    });
    let applied = node.admin_post(
        &admin(),
        "/api/v1/config/apply",
        body.to_string().as_bytes(),
    );
    assert_eq!(applied.status, 200, "apply: {}", applied.text());
}

/// Contract "Containers and limits": launch refuses a manifest above a
/// ceiling lowered since the approval. The pending job is failed
/// `limit_above_ceiling` at once, never claimed or created, and the
/// member's view names the cause; once the ceiling is raised again a new
/// job launches.
#[test]
fn a_job_above_a_lowered_ceiling_fails_limit_above_ceiling_and_never_launches() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xaa, 0xba, 0);
    // The manifest asks for 256 MiB; the ceiling drops to 128 MiB.
    apply_config(
        &work.node,
        &json!([{"path": "limits.job_max_memory_bytes", "value": 134_217_728}]),
    );
    let mut proxy = work.scripted_proxy(1);
    let refused = job(&work.node, &seeded, 1);
    wait_for("the job failed", ACT, || {
        let _ = proxy.poll(0);
        job_state(&work.node, &refused).state() == JobState::Failed
    });
    let after = job_state(&work.node, &refused);
    assert_eq!(after.outcome(), Some(ResultKind::LimitAboveCeiling));
    assert_eq!(after.attempts(), 0);
    assert!(the_lease(&work.node, &refused).is_none(), "never claimed");
    assert!(creates(&work.runner).is_empty(), "never created");
    assert_eq!(
        audit_details(&work.node, action::JOB_FAILED, "reason"),
        vec!["limit_above_ceiling".to_owned()]
    );
    let jobs = member_jobs(&work.node, &seeded);
    assert_eq!(jobs["jobs"][0]["state"], "failed");
    assert_eq!(jobs["jobs"][0]["outcome"], "limit_above_ceiling");

    apply_config(
        &work.node,
        &json!([{"path": "limits.job_max_memory_bytes", "value": 4_294_967_296_u64}]),
    );
    let launched = job(&work.node, &seeded, 2);
    wait_for("the next job claimed", ACT, || {
        let _ = proxy.poll(0);
        the_lease(&work.node, &launched).is_some()
    });
    assert_eq!(job_state(&work.node, &refused).state(), JobState::Failed);
}

/// Restarts `work`'s node on the same volume, runner and pod; the new
/// node's clock is set to the real time.
fn restart(work: WorkNode) -> WorkNode {
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    node.stop();
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .tune(move |options| options.with_pods(pods))
        .run();
    node.clock.set(real_now());
    WorkNode {
        node,
        runner,
        pod,
        volume,
    }
}

/// Writes a `claimed` lease for `job` as a previous process would have
/// (its secret is gone with that process).
fn claim_directly(node: &Node, job: &str, lease: u8) -> String {
    let hex = format!("{lease:02x}").repeat(16);
    let now = UnixTime::from_secs(node.now());
    node.store()
        .claim_lease(
            job,
            &ClaimArgs {
                lease: hex.clone(),
                secret_sha256: [7; 32],
                deadline: UnixTime::from_secs(now.as_secs() + 3_600),
                now,
                max_current: 4,
                max_current_per_member: 4,
            },
        )
        .expect("claim");
    hex
}

/// E3b.18, crash point "controller killed after the lease claim": after the
/// restart the `claimed` lease is expired without counting an attempt (its
/// secret is gone), but only by a list that began 30 s after the start, and
/// the job gets a new lease with a new secret.
#[test]
fn e3b_18_controller_killed_after_the_claim_expires_it_uncounted_after_30_s() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xc3, 0xd3, 0);
    // A runner that answers for another node keeps this process from
    // launching; the claim is written as the killed process left it.
    work.runner.set_node(tenant_b().public());
    let job = job(&work.node, &seeded, 1);
    let old = claim_directly(&work.node, &job, 0xc1);
    let work = restart(work);
    let mark = Instant::now();
    work.runner.set_node(work.node.did);
    std::thread::sleep(Duration::from_secs(5));
    let lease = work.node.store().lease(&old).expect("read").expect("lease");
    assert_eq!(
        lease.state(),
        LeaseState::Claimed,
        "an absent claim is not judged within 30 s of the start"
    );
    sleep_until(mark, AFTER_MARGIN);
    wait_for("the lost claim expired", ACT, || {
        work.node
            .store()
            .lease(&old)
            .expect("read")
            .is_some_and(|l| l.state() == LeaseState::Expired)
    });
    assert_eq!(job_state(&work.node, &job).attempts(), 0, "not counted");
    // Even an uncounted expiry backs off 30 s (the store's rule).
    work.node.clock.advance(31);
    wait_for("a new lease", ACT, || {
        leases_of(&work.node.store(), &job).len() == 2
    });
    let new = the_lease(&work.node, &job).expect("new lease");
    assert_ne!(new.secret_sha256(), [7; 32], "a new secret");
}

/// E3b.18 / E3b.19, crash point "after the runner's create" and "after
/// start and before `started` is recorded": a `claimed` lease whose
/// container the runner lists with a start time is counted once at once
/// after a restart, and its container is stopped.
#[test]
fn e3b_18_a_start_the_runner_records_is_counted_once_after_a_restart() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xab, 0xbb, 0);
    work.runner.set_node(tenant_b().public());
    let job = job(&work.node, &seeded, 1);
    let old = claim_directly(&work.node, &job, 0xc2);
    let old_id: LeaseId = old.parse().expect("lease");
    work.runner.insert_container(
        ContainerEntry {
            lease: old_id,
            owner: seeded.owner,
            generation: seeded.generation,
            installation: seeded.installation.parse::<InstallationId>().expect("id"),
            state: ContainerState::Running,
            started_at: Some(UnixTime::from_secs(real_now())),
            exit_code: None,
            slot: None,
            held: false,
        },
        image(),
    );
    let work = restart(work);
    work.runner.set_node(work.node.did);
    wait_for("the recorded start counted", ACT, || {
        work.node
            .store()
            .lease(&old)
            .expect("read")
            .is_some_and(|l| l.state() == LeaseState::Expired)
    });
    assert_eq!(job_state(&work.node, &job).attempts(), 1, "counted once");
    wait_for("the container stopped", ACT, || {
        work.runner
            .containers()
            .iter()
            .all(|c| c.lease != old_id || !c.state.may_run())
    });
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(job_state(&work.node, &job).attempts(), 1, "still once");
    assert_eq!(audit_count(&work.node, action::LEASE_EXPIRED), 1);
}

/// E3b.18, crash points "after the window opens" and "after the result
/// `PUT` and before the result is reported": a `started` lease survives a
/// controller restart (its container keeps running), the new process
/// reopens its window, and the result reported afterwards through a
/// restarted proxy is recorded once.
#[test]
fn e3b_18_a_started_lease_survives_a_restart_and_its_result_is_recorded_once() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xac, 0xbc, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 4);
    let lease = until_started(&work, &mut proxy, &job);
    let lease_id: LeaseId = lease.id().parse().expect("lease");

    let mut work = restart(work);
    work.volume.stop_signer();
    work.volume.start_signer();
    let mut proxy = work.scripted_proxy(2);
    wait_for("the window reopened", ACT, || {
        let _ = proxy.poll(0);
        windows(&signer_admin, seeded.pk) == 1
    });
    let view = proxy.poll(0).expect("poll");
    assert!(
        view.leases.iter().any(|l| l.lease == lease_id),
        "still listed"
    );
    let ack = proxy
        .report(&report(lease_id, "reports/x-4.json"))
        .expect("recorded");
    assert_eq!(ack.state, stratum_node_core::JobState::Succeeded);
    assert_eq!(
        proxy
            .report(&report(lease_id, "reports/x-4.json"))
            .expect("same"),
        ack
    );
    assert_eq!(audit_count(&work.node, action::JOB_SUCCEEDED), 1);
    assert_eq!(job_state(&work.node, &job).attempts(), 1);
}

/// E3b.18, crash point "proxy restarted": a lease claimed while the old
/// proxy held the view launches once the new boot has polled twice; the
/// replaced boot is refused.
#[test]
fn e3b_18_a_restarted_proxy_takes_over_and_the_launch_proceeds() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xad, 0xbd, 0);
    let mut old = work.scripted_proxy(1);
    old.poll(0).expect("old proxy");
    let job = job(&work.node, &seeded, 1);
    wait_for("the claim", ACT, || the_lease(&work.node, &job).is_some());
    old.poll(0).expect("lists the lease");
    let mut new = work.scripted_proxy(2);
    let lease = until_started(&work, &mut new, &job);
    assert_eq!(lease.attempt(), 1);
    assert_eq!(
        refused_status(&old.poll(0).expect_err("replaced")),
        Some(409)
    );
}

/// E3b.23 rule 3 (launch side): a create whose outcome is unknown (the
/// runner did not answer) is recorded under its owner; its lease is not
/// judged while its `not_after` may still let it land, and once that has
/// passed and a later list is empty it expires without counting.
#[test]
fn e3b_23_a_create_of_unknown_outcome_is_held_until_its_not_after_and_a_later_list() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xae, 0xbe, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    wait_for("the claim", ACT, || the_lease(&work.node, &job).is_some());
    let lease = the_lease(&work.node, &job).expect("lease");
    work.runner.go_down();
    let sent = Instant::now();
    hold(&mut proxy);
    std::thread::sleep(Duration::from_secs(4));
    work.runner.come_up();
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(
        work.node
            .store()
            .lease(lease.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Claimed,
        "an unanswered create is unknown, never evidence"
    );
    assert!(
        creates(&work.runner).is_empty(),
        "nothing reached the runner"
    );
    sleep_until(sent, Duration::from_secs(28));
    assert_eq!(
        work.node
            .store()
            .lease(lease.id())
            .expect("read")
            .expect("lease")
            .state(),
        LeaseState::Claimed,
        "not before its not_after"
    );
    wait_for("the unknown create judged", Duration::from_secs(20), || {
        work.node
            .store()
            .lease(lease.id())
            .expect("read")
            .is_some_and(|l| l.state() == LeaseState::Expired)
    });
    assert!(sent.elapsed() >= Duration::from_secs(30));
    assert_eq!(job_state(&work.node, &job).attempts(), 0, "not counted");
}

/// E3b.19: expiry at the deadline is a store transition and needs no
/// runner: with the runner down, a lease past its deadline still expires
/// and the job goes back to `pending`.
#[test]
fn e3b_19_a_lease_expires_at_its_deadline_while_the_runner_is_down() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xaf, 0xbf, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 1);
    until_started(&work, &mut proxy, &job);
    work.runner.go_down();
    work.node.clock.advance(301);
    wait_for("the lease expired with the runner down", ACT, || {
        the_lease(&work.node, &job).is_some_and(|l| l.state() == LeaseState::Expired)
    });
    let after = job_state(&work.node, &job);
    assert_eq!(after.state(), JobState::Pending);
    assert_eq!(after.attempts(), 1);
    work.runner.come_up();
}

/// E3b.18, crash point "runner killed with a container running": the
/// runner restarts (new boot, its containers kept). The lease stays
/// `started`, nothing is concluded from the restart, and the job's result
/// is recorded once.
#[test]
fn e3b_18_runner_killed_with_a_container_running_keeps_the_lease_and_records_once() {
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xb0, 0xc0, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 2);
    let lease = until_started(&work, &mut proxy, &job);
    let lease_id: LeaseId = lease.id().parse().expect("lease");
    work.runner.restart();
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(
        the_lease(&work.node, &job).expect("lease").state(),
        LeaseState::Started,
        "a runner restart that kept the container ends nothing"
    );
    let ack = proxy
        .report(&report(lease_id, "reports/x-2.json"))
        .expect("recorded");
    assert_eq!(
        proxy
            .report(&report(lease_id, "reports/x-2.json"))
            .expect("same"),
        ack
    );
    assert_eq!(audit_count(&work.node, action::JOB_SUCCEEDED), 1);
    assert_eq!(job_state(&work.node, &job).attempts(), 1);
}

/// E3b.18, crash point "tenant daemon restarted": every job container
/// exits 137. The attempt ends without a result (exit code 137, counted,
/// the job backs off); the next attempt starts once the backoff has passed
/// and the earlier container is settled, and its result is the one durable
/// result: exactly one `job.succeeded`.
#[test]
fn e3b_18_tenant_daemon_restarted_ends_the_attempt_and_the_retry_succeeds_once() {
    let mark = Instant::now();
    let work = work_node();
    let signer_admin = work.volume.signer_admin.clone();
    let seeded = seed(&work.node, &signer_admin, &tenant_a(), 0xb1, 0xc1, 0);
    let mut proxy = work.scripted_proxy(1);
    let job = job(&work.node, &seeded, 3);
    let first = until_started(&work, &mut proxy, &job);
    work.runner.restart_daemon();
    wait_for("the attempt ended", ACT, || {
        work.node
            .store()
            .lease(first.id())
            .expect("read")
            .is_some_and(|l| l.state() == LeaseState::Ended)
    });
    let after = job_state(&work.node, &job);
    assert_eq!(after.exit_code(), Some(137));
    assert_eq!(after.attempts(), 1);
    assert_eq!(after.state(), JobState::Pending);

    work.node.clock.advance(31);
    sleep_until(mark, AFTER_MARGIN);
    wait_for("the second attempt claimed", ACT, || {
        leases_of(&work.node.store(), &job).len() == 2
    });
    let second = until_started(&work, &mut proxy, &job);
    assert_eq!(second.attempt(), 2);
    let second_id: LeaseId = second.id().parse().expect("lease");
    proxy
        .report(&report(second_id, "reports/x-3.json"))
        .expect("recorded");
    assert_eq!(audit_count(&work.node, action::JOB_SUCCEEDED), 1);
    assert_eq!(job_state(&work.node, &job).state(), JobState::Succeeded);
}
