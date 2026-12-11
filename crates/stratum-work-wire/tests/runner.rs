//! `runner.sock` through `RunnerClient` against the `ScriptedRunner`
//! double: the shapes the controller relies on, and the double's switches.

use stratum_node_core::{
    DidNostr, ErrorCode, ImageId, InstallationId, JobLimits, PodPath, UnixTime,
};
use stratum_work_wire::lease::{not_after, LeaseId, LeaseSecret, MonoNanos};
use stratum_work_wire::runner::{
    container_name, ClientError, ContainerState, CreateRequest, JobEnv, RunLimits,
};
use stratum_work_wire::testing::{CreateBehaviour, RunnerCall, ScriptedRunner};

const NODE: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const OWNER: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";

fn node() -> DidNostr {
    DidNostr::from_hex(NODE).expect("node")
}

fn owner() -> DidNostr {
    DidNostr::from_hex(OWNER).expect("owner")
}

fn image() -> ImageId {
    ImageId::from_digest([0xcd; 32])
}

fn request(lease: u8, secret: LeaseSecret) -> CreateRequest {
    CreateRequest {
        lease: LeaseId::from_bytes([lease; 16]),
        owner: owner(),
        generation: 1,
        installation: InstallationId::from_bytes([9; 16]),
        image_id: image(),
        limits: RunLimits::from(JobLimits::DEFAULT),
        env: JobEnv {
            lease_secret: secret,
            lease_deadline: UnixTime::from_secs(1_800_000_000),
            pod: PodPath::pod_root(&owner()),
            installation: InstallationId::from_bytes([9; 16]),
            period: 1,
            period_start: None,
            period_end: None,
        },
        workspace: None,
        egress: false,
        not_after: not_after(),
    }
}

fn runner() -> (tempfile::TempDir, ScriptedRunner) {
    let dir = tempfile::tempdir().expect("dir");
    let runner = ScriptedRunner::start(dir.path().join("runner.sock"), node()).expect("start");
    runner.add_image(image(), Vec::new());
    (dir, runner)
}

#[test]
fn e3b_13_create_list_stop_and_remove_through_the_client() {
    let (_dir, runner) = runner();
    let client = runner.client();
    let secret = LeaseSecret::generate().expect("secret");
    let hash = secret.sha256();
    let created = client.create(&request(1, secret)).expect("create");
    assert!(created.limits_verified, "verified");
    assert_eq!(created.state, ContainerState::Running, "running");
    assert_eq!(
        created.name,
        container_name(&node(), &LeaseId::from_bytes([1; 16])),
        "name"
    );
    match runner.calls().last() {
        Some(RunnerCall::Create(recorded)) => {
            assert_eq!(
                recorded.secret_sha256, hash,
                "secret recorded only as its hash"
            );
            assert_eq!(recorded.env_names.len(), 5, "five names");
        }
        other => panic!("expected a create, got {other:?}"),
    }
    let listed = client.containers(Some(&owner())).expect("list");
    assert_eq!(listed.containers.len(), 1, "one container");
    assert!(listed.containers[0].started_at.is_some(), "started");
    let lease = LeaseId::from_bytes([1; 16]);
    assert_eq!(
        client.remove(&lease).expect_err("running").code(),
        Some("conflict"),
        "running refuses delete"
    );
    let stopped = client.stop(&lease).expect("stop");
    assert_eq!(stopped.state, ContainerState::Exited, "exited");
    client.remove(&lease).expect("delete after exit");
    assert!(
        client.containers(None).expect("list").containers.is_empty(),
        "removed"
    );
    assert_eq!(
        client.stop(&lease).expect_err("absent").code(),
        Some("not_found"),
        "stop of an absent container"
    );
}

#[test]
fn e3b_14_refusals_carry_the_contract_codes() {
    let (_dir, runner) = runner();
    let client = runner.client();
    let mut absent = request(2, LeaseSecret::generate().expect("secret"));
    absent.image_id = ImageId::from_digest([1; 32]);
    assert_eq!(
        client.create(&absent).expect_err("absent").code(),
        Some(ErrorCode::IMAGE_ABSENT.as_str()),
        "image absent"
    );
    let volumed = ImageId::from_digest([2; 32]);
    runner.add_image(volumed.clone(), vec!["/data".to_owned()]);
    let mut with_volume = request(3, LeaseSecret::generate().expect("secret"));
    with_volume.image_id = volumed.clone();
    assert_eq!(
        client.create(&with_volume).expect_err("volumes").code(),
        Some(ErrorCode::IMAGE_HAS_VOLUMES.as_str()),
        "image has volumes"
    );
    assert_eq!(
        client.image(&volumed).expect("facts").map(|f| f.volumes),
        Some(vec!["/data".to_owned()]),
        "volumes reported"
    );
    assert_eq!(
        client
            .image(&ImageId::from_digest([7; 32]))
            .expect("absent"),
        None,
        "404 is None"
    );
    let mut expired = request(4, LeaseSecret::generate().expect("secret"));
    expired.not_after = MonoNanos::new(1);
    assert_eq!(
        client.create(&expired).expect_err("expired").code(),
        Some(ErrorCode::CREATE_EXPIRED.as_str()),
        "create expired"
    );
    client
        .create(&request(5, LeaseSecret::generate().expect("secret")))
        .expect("first");
    let mut other = request(5, LeaseSecret::generate().expect("secret"));
    other.generation = 2;
    assert_eq!(
        client.create(&other).expect_err("conflict").code(),
        Some(ErrorCode::CONTAINER_IDENTITY_CONFLICT.as_str()),
        "identity conflict"
    );
    let again = client
        .create(&request(5, LeaseSecret::generate().expect("secret")))
        .expect("same identity returns the container");
    assert_eq!(again.state, ContainerState::Running, "existing container");
}

#[test]
fn e3b_15_unverified_limits_answer_false_and_leave_the_container_exited() {
    let (_dir, runner) = runner();
    runner.set_create(CreateBehaviour::LimitsNotVerified);
    let created = runner
        .client()
        .create(&request(6, LeaseSecret::generate().expect("secret")))
        .expect("create");
    assert!(!created.limits_verified, "not verified");
    assert_eq!(created.state, ContainerState::Exited, "already killed");
}

#[test]
fn e3b_25_an_unreachable_runner_is_an_io_error_never_an_answer() {
    let (_dir, runner) = runner();
    runner.go_down();
    let err = runner.client().containers(None).expect_err("down");
    assert!(matches!(err, ClientError::Io(_)), "{err:?}");
    runner.come_up();
    runner.client().containers(None).expect("up again");
    runner.refuse_next(503, "busy");
    assert_eq!(
        runner.client().info().expect_err("scripted").code(),
        Some("busy"),
        "scripted refusal"
    );
}

#[test]
fn e3b_18_a_daemon_restart_exits_every_container_with_137() {
    let (_dir, runner) = runner();
    let client = runner.client();
    let before = client.info().expect("info").boot;
    client
        .create(&request(7, LeaseSecret::generate().expect("secret")))
        .expect("create");
    runner.restart_daemon();
    assert_ne!(client.info().expect("info").boot, before, "new boot");
    let entry = &client.containers(None).expect("list").containers[0];
    assert_eq!(
        (entry.state, entry.exit_code),
        (ContainerState::Exited, Some(137)),
        "137"
    );
    let stopped = client.stop_owner(&owner()).expect("owner stop");
    assert_eq!(stopped.remaining.len(), 1, "remaining listed");
}
