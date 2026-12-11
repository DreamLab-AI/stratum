//! Wave 0 wiring: `proxy.sock` and the three routers, the work flags, the
//! restore's lease expiry, and one proof per test double.

use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::json;
use stratum_controller::{
    restore_with_pods, BootError, PodOptions, WorkOptions, GATE_SOCKET_NAME, PROXY_SOCKET_NAME,
    TENANT_SOCKET_NAME,
};
use stratum_node_core::{
    render_offered, ContainerGrant, DidNostr, EventId, OfferedGrant, Sha256Digest, UnixTime,
};
use stratum_signer::client::AdminClient;
use stratum_signer::wire::CreateKeyRequest;
use stratum_store::{
    Actor, ClaimArgs, Consent, GrantRecord, InstallationKey, LeaseState, Mutation, NewApplication,
    NewInstallation, NewJob, OfferedContainer, Store, StoredResponse,
};
use stratum_work_wire::runner::ClientError;
use stratum_work_wire::testing::RunnerCall;

use crate::common::{
    active, admin, bind, fresh, listing, pq_identity, send_tcp, send_unix, tenant_a, write_0600,
    GateMode, GateSim, Node, PodStandIn, Req, Resp, Start, Volume, ORIGIN, T0,
};
use crate::support::{block_on, pods_with_work, proxy_dir, runner_socket, WorkNode};

/// The security headers every controller response carries.
fn assert_secure(resp: &Resp, what: &str) {
    assert_eq!(
        resp.header("x-content-type-options"),
        Some("nosniff"),
        "{what}: security headers"
    );
    assert_eq!(resp.header("cache-control"), Some("no-store"), "{what}");
}

fn assert_not_found(resp: &Resp, what: &str) {
    assert_eq!(resp.status, 404, "{what}: {}", resp.text());
    assert_eq!(resp.code(), "not_found", "{what}");
    assert_secure(resp, what);
}

/// The double proof for `ScriptedRunner`: the controller's own runner
/// handle reaches it on `--runner-socket` and it answers for the node.
#[test]
fn e3b2_harness_scripted_runner_answers_through_the_controllers_runner_handle() {
    let work = WorkNode::start();
    let handle = work.node.handle();
    assert_eq!(
        handle.runner_socket(),
        Some(work.runner_socket()),
        "the node holds the runner socket it was given"
    );
    let info = block_on(handle.runner_info())
        .expect("a node with work has a runner")
        .expect("the scripted runner answers");
    assert_eq!(info.node, work.node.did, "the runner answers for this node");
    assert!(
        work.runner.calls().contains(&RunnerCall::Info),
        "the call reached the scripted runner: {:?}",
        work.runner.calls()
    );
    work.runner.go_down();
    let down = block_on(handle.runner_info()).expect("still configured");
    assert!(
        down.is_err_and(|err| err.is_unreachable()),
        "a runner that is down is unreachable, never a refusal"
    );
}

/// The double proof for `ScriptedProxy`: it reaches the controller over
/// `proxy.sock`, and the answer is the controller's (404 `not_found` until
/// engineer E adds the lease view, then a view).
#[test]
fn e3b2_harness_scripted_proxy_reaches_the_controller_on_proxy_sock() {
    let work = WorkNode::start();
    let mut proxy = work.scripted_proxy(7);
    match proxy.poll(0) {
        Ok(view) => assert_eq!(view.lease_secs, 300, "a lease view from the controller"),
        Err(ClientError::Refused { status, code, .. }) => {
            assert_eq!(
                (status, code.as_str()),
                (404, "not_found"),
                "the wave 0 answer"
            );
        }
        Err(err) => panic!("the proxy did not reach the controller: {err}"),
    }
}

/// The double proof for the manual clock: the controller reads its time
/// from `node.clock`, so advancing it makes a request signed at the old
/// time stale.
#[test]
fn e3b2_harness_manual_clock_drives_the_controllers_time() {
    let work = WorkNode::start();
    let node = &work.node;
    let before = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(before.status, 200, "signed now: {}", before.text());
    let old = node.now();
    node.clock.advance(3600);
    let auth = crate::common::sign(
        &admin(),
        "GET",
        &node.admin_url("/api/v1/members"),
        None,
        old,
    );
    let stale = node.admin(Req::get("/api/v1/members").header("Authorization", &auth));
    assert_eq!(stale.status, 401, "signed an hour ago: {}", stale.text());
    let after = node.admin_get(&admin(), "/api/v1/members");
    assert_eq!(after.status, 200, "signed at the advanced time");
}

/// Each socket serves only its own routes: `proxy.sock` answers 404 for the
/// gate's, the tenant's and the administrator's paths, and neither the
/// loopback API nor `tenant.sock` serves the proxy's paths. Every answer
/// carries the security headers.
#[test]
fn e3b2_wiring_each_socket_serves_only_its_own_routes() {
    let work = WorkNode::start();
    let proxy = work.proxy_socket();
    for path in [
        "/internal/v1/directory",
        "/api/v1/admission/notice",
        "/api/v1/members",
        "/api/v1/installations",
        "/healthz",
    ] {
        assert_not_found(
            &send_unix(&proxy, &Req::get(path)),
            &format!("proxy.sock GET {path}"),
        );
    }
    assert_not_found(
        &send_unix(&proxy, &Req::post("/api/v1/admission/redeem", b"{}")),
        "proxy.sock POST a tenant route",
    );
    for path in ["/internal/v1/leases", "/internal/v1/results"] {
        let loopback = send_tcp(
            work.node.addr,
            &Req::get(path).host(&work.node.addr.to_string()),
        );
        assert_not_found(&loopback, &format!("loopback GET {path}"));
        assert_not_found(
            &send_unix(&work.volume.tenant_sock(), &Req::get(path)),
            &format!("tenant.sock GET {path}"),
        );
    }
}

/// `proxy.sock` is a socket of mode 0600, alone in its directory.
#[test]
fn e3b2_wiring_proxy_sock_is_owner_only_and_alone_in_its_directory() {
    let work = WorkNode::start();
    let meta = std::fs::symlink_metadata(work.proxy_socket()).expect("stat proxy.sock");
    assert!(meta.file_type().is_socket(), "a socket");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600, "owner-only");
    assert_eq!(
        listing(&proxy_dir(&work.volume)),
        vec![PROXY_SOCKET_NAME.to_owned()],
        "nothing else in the directory the proxy mounts"
    );
    assert!(
        !listing(&work.volume.run).contains(&PROXY_SOCKET_NAME.to_owned()),
        "not in the run directory"
    );
}

fn start_with_proxy_dir(volume: &Volume, pod: &PodStandIn, dir: &Path) -> Result<Node, BootError> {
    let pods = PodOptions::new(&volume.run, &volume.control, pod.upstream(), &volume.pods)
        .with_work(WorkOptions::new(runner_socket(volume), dir));
    Start::new(volume, pod)
        .tune(move |options| options.with_pods(pods))
        .try_run()
}

/// A proxy socket directory that is, holds or lies inside the run, control
/// or state directory refuses the start: the proxy mounts it and must not
/// reach `gate.sock`, `tenant.sock`, the pod admin key or the store.
#[test]
fn e3b2_wiring_a_proxy_directory_beside_a_private_directory_refuses_the_start() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    for (dir, what) in [
        (volume.run.clone(), "the run directory itself"),
        (volume.control.join("proxy"), "inside the control directory"),
        (
            volume.dir.path().to_path_buf(),
            "holding the state directory",
        ),
    ] {
        match start_with_proxy_dir(&volume, &pod, &dir) {
            Err(BootError::Socket(err)) => assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidInput,
                "{what}: {err}"
            ),
            Err(other) => panic!("{what}: refused for another reason: {other}"),
            Ok(node) => {
                node.stop();
                panic!("{what}: the start was not refused");
            }
        }
    }
    let node = start_with_proxy_dir(&volume, &pod, &proxy_dir(&volume)).expect("its own directory");
    node.stop();
}

fn start_with_egress_dir(volume: &Volume, pod: &PodStandIn, dir: &Path) -> Result<Node, BootError> {
    let pods = PodOptions::new(&volume.run, &volume.control, pod.upstream(), &volume.pods)
        .with_work(WorkOptions::new(runner_socket(volume), proxy_dir(volume)).with_egress(dir));
    Start::new(volume, pod)
        .tune(move |options| options.with_pods(pods))
        .try_run()
}

/// SJ91: an egress socket directory that is, holds or lies inside the run,
/// control or state directory **or the proxy's directory** refuses the
/// start (the egress service must reach no secret-release route and the
/// proxy no egress one); its own directory binds `egress.sock` alone, mode
/// 0600.
#[test]
fn sj91_an_egress_directory_beside_a_private_or_the_proxy_directory_refuses_the_start() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    for (dir, what) in [
        (volume.run.clone(), "the run directory itself"),
        (
            volume.control.join("egress"),
            "inside the control directory",
        ),
        (
            volume.dir.path().to_path_buf(),
            "holding the state directory",
        ),
        (proxy_dir(&volume), "the proxy's directory itself"),
        (
            proxy_dir(&volume).join("egress"),
            "inside the proxy's directory",
        ),
    ] {
        match start_with_egress_dir(&volume, &pod, &dir) {
            Err(BootError::Socket(err)) => assert_eq!(
                err.kind(),
                std::io::ErrorKind::InvalidInput,
                "{what}: {err}"
            ),
            Err(other) => panic!("{what}: refused for another reason: {other}"),
            Ok(node) => {
                node.stop();
                panic!("{what}: the start was not refused");
            }
        }
    }
    let own = volume.dir.path().join("egress-run");
    let node = start_with_egress_dir(&volume, &pod, &own).expect("its own directory");
    let socket = own.join("egress.sock");
    let meta = std::fs::symlink_metadata(&socket).expect("stat egress.sock");
    assert!(meta.file_type().is_socket(), "a socket");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600, "owner-only");
    assert_eq!(listing(&own), vec!["egress.sock".to_owned()], "alone");
    assert_eq!(
        listing(&proxy_dir(&volume)),
        vec![PROXY_SOCKET_NAME.to_owned()],
        "the proxy's directory holds proxy.sock only"
    );
    node.stop();
}

/// A node without work behaves as before: no `proxy.sock`, no runner.
#[test]
fn e3b2_wiring_a_node_without_work_is_unchanged() {
    let (volume, _pod, node) = fresh();
    assert_eq!(node.handle().runner_socket(), None, "no runner");
    assert!(block_on(node.handle().runner_info()).is_none(), "no call");
    assert_eq!(
        listing(&volume.run),
        vec![GATE_SOCKET_NAME.to_owned(), TENANT_SOCKET_NAME.to_owned()],
        "the run directory holds the two Step 2 sockets only"
    );
    assert!(
        listing(&proxy_dir(&volume)).is_empty(),
        "no proxy directory"
    );
}

/// A node with work stops promptly: the three workers and `proxy.sock`'s
/// server end at shutdown.
#[test]
fn e3b2_wiring_a_node_with_work_shuts_down() {
    let work = WorkNode::start();
    let (done, finished) = std::sync::mpsc::channel();
    let WorkNode {
        node,
        runner,
        pod,
        volume,
    } = work;
    std::thread::spawn(move || {
        node.stop();
        let _ = done.send(());
    });
    finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the node stopped within 20 s");
    drop((runner, pod, volume));
}

/// The two work flags go together and need the four pod flags; `--help`
/// names both.
#[test]
fn e3b2_wiring_work_flags_go_together_and_need_the_pod_flags() {
    let stratumd = env!("CARGO_BIN_EXE_stratumd");
    let help = Command::new(stratumd)
        .args(["serve", "--help"])
        .output()
        .expect("run stratumd");
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(
        text.contains("--runner-socket") && text.contains("--proxy-socket-dir"),
        "{text}"
    );
    let dir = tempfile::tempdir().expect("temp dir");
    let state = dir.path().join("state");
    let pod_flags = [
        "--run-dir",
        "/nonexistent/run",
        "--control-dir",
        "/nonexistent/control",
        "--pod-upstream",
        "127.0.0.1:1",
        "--pod-data-dir",
        "/nonexistent/pods",
    ];
    for extra in [
        vec!["--runner-socket", "/nonexistent/runner.sock"],
        vec!["--proxy-socket-dir", "/nonexistent/proxy"],
        vec![
            "--runner-socket",
            "/nonexistent/runner.sock",
            "--proxy-socket-dir",
            "/nonexistent/proxy",
        ],
    ] {
        let alone = Command::new(stratumd)
            .args(["serve", "--state-dir"])
            .arg(&state)
            .args(&extra)
            .output()
            .expect("run stratumd");
        assert_eq!(
            alone.status.code(),
            Some(2),
            "{extra:?} without the pod flags"
        );
    }
    for extra in [
        ["--runner-socket", "/nonexistent/runner.sock"],
        ["--proxy-socket-dir", "/nonexistent/proxy"],
    ] {
        let half = Command::new(stratumd)
            .args(["serve", "--state-dir"])
            .arg(&state)
            .args(pod_flags)
            .args(extra)
            .output()
            .expect("run stratumd");
        assert_eq!(half.status.code(), Some(2), "{extra:?} alone");
    }
    assert!(!state.exists(), "a refused command line touches nothing");
}

// ------------------------------------------------------------ restore

const APPLICATION: &str = "000000000000000000000000000000a1";
const INSTALLATION: &str = "000000000000000000000000000000b1";
const JOB: &str = "000000000000000000000000000000c1";
const LEASE: &str = "000000000000000000000000000000d1";

fn mutation(signer: DidNostr, operation: &str, tag: u8, now: UnixTime) -> Mutation {
    Mutation::new(EventId::from_bytes([tag; 32]), signer, now)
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

/// Has the signer make the installation's key, attaches it with one
/// granted container, and records the owner's consent.
fn attach_signer_key_and_consent(
    store: &mut Store,
    volume: &Volume,
    owner: DidNostr,
    generation: u64,
    now: UnixTime,
) {
    let created = AdminClient::new(&volume.signer_admin)
        .create_key(&CreateKeyRequest {
            installation: INSTALLATION.to_owned(),
            owner,
            generation,
            origin: ORIGIN.to_owned(),
        })
        .expect("the signer makes the key");
    let grants: Vec<ContainerGrant> = serde_json::from_value(json!([
        {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]}
    ]))
    .expect("grant");
    let offered: Vec<OfferedContainer> = render_offered(&created.pk, &owner, &grants)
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
            INSTALLATION,
            &InstallationKey {
                pk: created.pk,
                origin: ORIGIN.to_owned(),
            },
            &offered,
            now,
        )
        .expect("attach");
    let rows = store.grant_records(INSTALLATION).expect("rows");
    store
        .consent_installation(
            &mutation(owner, "seed-consent", 0xe3, now),
            INSTALLATION,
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
}

/// Writes, through the store, an approved application, an `active`
/// installation of `tenant_a` with a key the signer made, and a job whose
/// lease is `started`: the state a backup taken mid-job holds.
fn seed_started_lease(node: &Node, volume: &Volume) {
    let owner = tenant_a().public();
    let now = UnixTime::from_secs(node.now());
    let mut store = node.store();
    let generation = store
        .member(owner)
        .expect("read")
        .expect("member")
        .generation();
    store
        .approve_application(
            &mutation(admin().public(), "seed-approve", 0xe1, now),
            &NewApplication {
                id: APPLICATION.to_owned(),
                name: "report".to_owned(),
                version: "1.0.0".to_owned(),
                image_id: format!("sha256:{}", "ab".repeat(32)),
                manifest_json: r#"{"name":"report","max_body_bytes":65536}"#.to_owned(),
                egress: stratum_node_core::EgressApproval::default(),
            },
            ok,
        )
        .expect("approve");
    store
        .create_installation(
            &mutation(owner, "seed-install", 0xe2, now),
            &NewInstallation {
                id: INSTALLATION.to_owned(),
                application: APPLICATION.to_owned(),
                schedule_secs: 0,
                workspace_mode: stratum_store::WorkspaceMode::None,
                calendar: None,
            },
            &stratum_store::InstallBounds::UNBOUNDED,
            ok,
        )
        .expect("create installation");
    attach_signer_key_and_consent(&mut store, volume, owner, generation, now);
    store
        .create_job(
            &NewJob {
                id: JOB.to_owned(),
                installation: INSTALLATION.to_owned(),
                period: 1,
            },
            generation,
            Actor::System,
            now,
        )
        .expect("job");
    store
        .claim_lease(
            JOB,
            &ClaimArgs {
                lease: LEASE.to_owned(),
                secret_sha256: [7; 32],
                deadline: UnixTime::from_secs(now.as_secs() + 600),
                now,
                max_current: 4,
                max_current_per_member: 4,
            },
        )
        .expect("claim");
    store
        .start_lease(LEASE, "stratum-test-lease", now)
        .expect("start");
    assert_eq!(
        store.current_leases().expect("read").len(),
        1,
        "the backed-up store holds a live lease"
    );
}

/// Contract "Restore" (Q35, store report "Needs the lead" 1): a restored
/// store holds no live lease. The lease a backup caught `started` is
/// `expired` by the restore, and its job is pending again.
#[test]
fn e3b_18_a_restored_store_has_no_live_lease() {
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
    seed_started_lease(&node, &volume);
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

    let scratch = volume.dir.path().join("scratch");
    std::fs::create_dir(&scratch).expect("scratch");
    let identity_file = scratch.join("identity");
    write_0600(&identity_file, &identity);
    let pods = scratch.join("pods");
    std::fs::create_dir(&pods).expect("pod destination");
    let state = scratch.join("state");
    restore_with_pods(
        &backup,
        &state,
        &scratch.join("keys"),
        Some(&pods),
        &identity_file,
        &identity_file,
        &node_did,
        UnixTime::from_secs(T0 + 100),
    )
    .expect("restore");

    let restored = Store::open(state.join("stratum.db")).expect("open the restored store");
    assert!(
        restored.current_leases().expect("read").is_empty(),
        "no lease is live after a restore"
    );
    let lease = restored.lease(LEASE).expect("read").expect("lease");
    assert_eq!(lease.state(), LeaseState::Expired, "expired by the restore");
    let job = restored.job(JOB).expect("read").expect("job");
    assert_eq!(
        (job.state(), job.attempts()),
        (stratum_store::JobState::Pending, 1),
        "the started attempt counted; the job waits for another"
    );
}

/// The run directory's sockets are untouched by work: a node with work
/// still binds `tenant.sock` and `gate.sock` there, and only there.
#[test]
fn e3b2_wiring_a_node_with_work_keeps_the_step_2_sockets() {
    let volume = Volume::new();
    let pod = PodStandIn::start(volume.pods.clone());
    let pods = pods_with_work(&volume, pod.upstream());
    let node = Start::new(&volume, &pod)
        .tune(move |options| options.with_pods(pods))
        .run();
    assert_eq!(
        listing(&volume.run),
        vec![GATE_SOCKET_NAME.to_owned(), TENANT_SOCKET_NAME.to_owned()]
    );
    node.stop();
}
