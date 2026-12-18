//! The runner's behaviour on the in-process fake daemon: E3b.13 (identity),
//! E3b.14 (refusals, start checks, own label only), E3b.15 (limits),
//! E3b.28a (volumes), rule 2 (per-owner order) and `not_after`.

use std::sync::Arc;
use std::time::Duration;

use stratum_node_core::ErrorCode;
use stratum_work_wire::lease::{LeaseId, MonoNanos};
use stratum_work_wire::runner::{container_name, ContainerState, LABEL_GENERATION};

use super::{daemon, did, image, lease, node, request, runner_on, BRIDGE};
use crate::fake::{FakeBackend, FakeCall, FakeCgroup, LimitsMode};
use crate::profile::build_spec;
use crate::service::{Runner, RunnerConfig, StartError};
use crate::validate::Ceilings;

fn creates(backend: &FakeBackend) -> usize {
    backend.created_specs().len()
}

fn kills(backend: &FakeBackend) -> usize {
    backend
        .calls()
        .iter()
        .filter(|call| matches!(call, FakeCall::Kill(_)))
        .count()
}

fn stops(backend: &FakeBackend) -> usize {
    backend
        .calls()
        .iter()
        .filter(|call| matches!(call, FakeCall::Stop(_)))
        .count()
}

fn acts_on_containers(backend: &FakeBackend) -> bool {
    backend.calls().iter().any(|call| {
        matches!(
            call,
            FakeCall::Start(_) | FakeCall::Stop(_) | FakeCall::Kill(_) | FakeCall::Remove(_)
        )
    })
}

#[tokio::test]
async fn e3b_15_a_create_with_applied_limits_is_verified_and_running() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let created = runner
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    assert!(created.limits_verified, "{created:?}");
    assert_eq!(created.state, ContainerState::Running, "running");
    assert_eq!(
        created.name,
        container_name(&node(), &lease(1)),
        "the fixed name"
    );
    assert_eq!(created.id.len(), 64, "the full ID");
    assert_eq!(kills(&backend), 0, "nothing killed");
}

#[tokio::test]
async fn e3b_15_limits_not_applied_are_killed_and_reported() {
    for mode in [LimitsMode::Withhold, LimitsMode::SwapUnlimited] {
        let backend = daemon();
        backend.set_limits(mode);
        let runner = runner_on(node(), &backend).await;
        let created = runner
            .create(request(did(2), lease(1)))
            .await
            .expect("answered");
        assert!(!created.limits_verified, "{mode:?}: not verified");
        assert_eq!(
            created.state,
            ContainerState::Exited,
            "{mode:?}: killed already"
        );
        assert_eq!(kills(&backend), 1, "{mode:?}: one kill");
        assert_eq!(
            backend.state_of(&created.name),
            Some(ContainerState::Exited),
            "{mode:?}: the daemon shows it exited"
        );
    }
}

#[tokio::test]
async fn e3b_13_the_created_spec_matches_the_expected_profile() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let request = request(did(2), lease(1));
    let wanted = build_spec(&node(), BRIDGE, &request);
    runner.create(request).await.expect("created");
    let specs = backend.created_specs();
    assert_eq!(specs.len(), 1, "one create");
    let got = &specs[0];
    assert_eq!(
        crate::profile::expected(got).differences(&crate::profile::expected(&wanted)),
        Vec::<&str>::new(),
        "the backend received the fixed profile"
    );
    assert_eq!(got.labels, wanted.labels, "the labels");
    assert_eq!(
        got.env.names(),
        vec![
            "STRATUM_LEASE_SECRET",
            "STRATUM_LEASE_DEADLINE",
            "STRATUM_POD",
            "STRATUM_INSTALLATION",
            "STRATUM_PERIOD"
        ],
        "exactly the fixed environment"
    );
}

#[tokio::test]
async fn e3b_13_the_same_identity_returns_the_existing_container() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let first = runner
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    let again = runner
        .create(request(did(2), lease(1)))
        .await
        .expect("returned");
    assert_eq!(first.id, again.id, "the same container");
    assert!(again.limits_verified, "verified again");
    assert_eq!(creates(&backend), 1, "no second create");
}

#[tokio::test]
async fn e3b_13_a_reused_name_with_other_labels_is_an_identity_conflict() {
    let backend = daemon();
    let mut other = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
    other
        .labels
        .insert(LABEL_GENERATION.to_owned(), "2".to_owned());
    backend.adopt(other, ContainerState::Running);
    let runner = runner_on(node(), &backend).await;
    let refusal = runner
        .create(request(did(2), lease(1)))
        .await
        .expect_err("refused");
    assert_eq!(
        refusal.code,
        ErrorCode::CONTAINER_IDENTITY_CONFLICT.as_str(),
        "{refusal:?}"
    );
    assert_eq!(refusal.status, 409, "409");
    assert!(
        !acts_on_containers(&backend),
        "neither started, stopped nor removed"
    );
    assert_eq!(creates(&backend), 0, "no create");
}

#[tokio::test]
async fn e3b_13_a_reused_name_with_another_profile_is_an_identity_conflict() {
    let backend = daemon();
    let mut other = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
    other.memory *= 2;
    other.memory_swap = other.memory;
    backend.adopt(other, ContainerState::Running);
    let runner = runner_on(node(), &backend).await;
    let refusal = runner
        .create(request(did(2), lease(1)))
        .await
        .expect_err("refused");
    assert_eq!(
        refusal.code,
        ErrorCode::CONTAINER_IDENTITY_CONFLICT.as_str(),
        "{refusal:?}"
    );
    assert!(!acts_on_containers(&backend), "left alone");
}

#[tokio::test]
async fn e3b_14_an_absent_image_is_refused() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let mut request = request(did(2), lease(1));
    request.image_id = image(9);
    let refusal = runner.create(request).await.expect_err("refused");
    assert_eq!(
        refusal.code,
        ErrorCode::IMAGE_ABSENT.as_str(),
        "{refusal:?}"
    );
    assert_eq!(refusal.status, 409, "409 at create");
    assert_eq!(creates(&backend), 0, "no create");
}

#[tokio::test]
async fn e3b_28a_an_image_declaring_a_volume_is_refused_at_create() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let mut request = request(did(2), lease(1));
    request.image_id = image(2);
    let refusal = runner.create(request).await.expect_err("refused");
    assert_eq!(
        refusal.code,
        ErrorCode::IMAGE_HAS_VOLUMES.as_str(),
        "{refusal:?}"
    );
    assert_eq!(refusal.status, 409, "409");
    assert_eq!(creates(&backend), 0, "no create");
    let facts = runner
        .image(&image(2))
        .await
        .expect("the image route answers");
    assert_eq!(facts.volumes, vec!["/data"], "the volumes, for approval");
    let absent = runner.image(&image(9)).await.expect_err("absent");
    assert_eq!(
        (absent.status, absent.code),
        (404, "image_absent"),
        "404 on the image route"
    );
}

#[tokio::test]
async fn e3b_14_a_create_past_its_not_after_is_refused_before_anything() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    let mut request = request(did(2), lease(1));
    request.not_after = MonoNanos::new(MonoNanos::now().get().saturating_sub(1));
    let refusal = runner.create(request).await.expect_err("refused");
    assert_eq!(
        (refusal.status, refusal.code),
        (409, "create_expired"),
        "{refusal:?}"
    );
    assert_eq!(creates(&backend), 0, "no create");
    assert!(
        !backend
            .calls()
            .iter()
            .any(|c| matches!(c, FakeCall::Inspect(_) | FakeCall::Image(_))),
        "not even begun"
    );
}

#[tokio::test]
async fn e3b_14_a_create_whose_not_after_passes_in_the_queue_is_refused() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(400));
    let runner = runner_on(node(), &backend).await;
    let first = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(2), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut late = request(did(2), lease(2));
    late.not_after = MonoNanos::now().saturating_add(Duration::from_millis(100));
    let refusal = runner.create(late).await.expect_err("refused");
    assert_eq!(refusal.code, "create_expired", "{refusal:?}");
    assert!(
        first.await.expect("joined").is_ok(),
        "the first create finished"
    );
    assert_eq!(
        creates(&backend),
        1,
        "only the first was sent to the daemon"
    );
}

#[tokio::test]
async fn e3b_23_rule_2_a_list_for_an_owner_waits_for_a_create_begun() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(300));
    let runner = runner_on(node(), &backend).await;
    let create = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(2), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let list = runner.list(Some(&did(2))).await.expect("listed");
    assert_eq!(
        list.containers.len(),
        1,
        "the list is ordered after the create: {list:?}"
    );
    assert_eq!(list.containers[0].lease, lease(1), "that lease");
    assert!(create.await.expect("joined").is_ok(), "created");
}

#[tokio::test]
async fn e3b_23_rule_2_an_unscoped_list_waits_for_every_create_begun() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(300));
    let runner = runner_on(node(), &backend).await;
    let create = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(3), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let list = runner.list(None).await.expect("listed");
    assert_eq!(
        list.containers.len(),
        1,
        "ordered after the create: {list:?}"
    );
    assert!(create.await.expect("joined").is_ok(), "created");
}

#[tokio::test]
async fn e3b_23_rule_2_a_stop_for_a_lease_whose_create_is_running_waits_and_stops_it() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(300));
    let runner = runner_on(node(), &backend).await;
    let create = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(2), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let stopped = runner.stop(&lease(1)).await.expect("stopped, not 404");
    assert_eq!(stopped.state, ContainerState::Exited, "{stopped:?}");
    assert_eq!(stopped.exit_code, Some(143), "SIGTERM");
    assert!(
        create.await.expect("joined").is_ok(),
        "the create finished first"
    );
}

#[tokio::test]
async fn e3b_23_rule_2_another_owner_is_not_held_up() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(500));
    let runner = runner_on(node(), &backend).await;
    let slow = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(2), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = std::time::Instant::now();
    let list = runner.list(Some(&did(3))).await.expect("listed");
    assert!(list.containers.is_empty(), "no containers of owner 3");
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "not queued behind owner 2"
    );
    assert!(slow.await.expect("joined").is_ok(), "created");
}

#[tokio::test]
async fn e3b_23_rule_2_an_unscoped_list_does_not_block_another_owners_create() {
    let backend = daemon();
    backend.set_create_delay(Duration::from_millis(500));
    let runner = runner_on(node(), &backend).await;
    let slow = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.create(request(did(2), lease(1))).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let unscoped = {
        let runner = Arc::clone(&runner);
        tokio::spawn(async move { runner.list(None).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Remove delay before owner 3's create so it completes immediately if not
    // queued behind owner 2 or the waiting unscoped list.
    backend.set_create_delay(Duration::ZERO);
    let started = std::time::Instant::now();
    let created = runner.create(request(did(3), lease(2))).await;
    assert!(created.is_ok(), "owner 3 create succeeded: {created:?}");
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "owner 3 create was not blocked behind owner 2 or list(None): {:?}",
        started.elapsed()
    );
    assert!(slow.await.expect("joined").is_ok(), "owner 2 created");
    let listed = unscoped.await.expect("joined").expect("listed");
    assert!(
        listed.containers.iter().any(|c| c.lease == lease(1)),
        "unscoped list still waited for owner 2's already-begun create: {listed:?}"
    );
}

#[tokio::test]
async fn e3b_25_owner_stop_ends_every_generation_and_lists_what_remains() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    runner
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    let mut older = request(did(2), lease(2));
    older.generation = 0;
    runner.create(older).await.expect("created");
    runner
        .create(request(did(3), lease(3)))
        .await
        .expect("created");
    let stopped = runner.stop_owner(&did(2)).await.expect("stopped");
    assert_eq!(
        stopped.remaining.len(),
        2,
        "both remain, exited: {stopped:?}"
    );
    assert!(
        stopped
            .remaining
            .iter()
            .all(|c| c.state == ContainerState::Exited),
        "every one exited"
    );
    assert_eq!(
        backend.state_of(&container_name(&node(), &lease(3))),
        Some(ContainerState::Running),
        "the other owner's job runs on"
    );
}

#[tokio::test]
async fn e3b_23_a_created_container_that_never_started_is_removed_by_a_stop() {
    let backend = daemon();
    let spec = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
    backend.adopt(spec, ContainerState::Created);
    let runner = runner_on(node(), &backend).await;
    let stopped = runner.stop(&lease(1)).await.expect("stopped");
    assert_eq!(stopped.state, ContainerState::Absent, "{stopped:?}");
    assert_eq!(backend.container_count(), 0, "removed");
}

#[tokio::test]
async fn e3b_19_remove_is_refused_while_running_and_idempotent_after() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    runner
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    let refusal = runner.remove(&lease(1)).await.expect_err("running");
    assert_eq!(
        (refusal.status, refusal.code),
        (409, "conflict"),
        "{refusal:?}"
    );
    runner.stop(&lease(1)).await.expect("stopped");
    runner.remove(&lease(1)).await.expect("removed");
    runner
        .remove(&lease(1))
        .await
        .expect("removing again succeeds");
    let refusal = runner.stop(&lease(1)).await.expect_err("gone");
    assert_eq!(
        (refusal.status, refusal.code),
        (404, "not_found"),
        "{refusal:?}"
    );
}

#[tokio::test]
async fn e3b_14_two_runners_for_two_nodes_on_one_daemon_see_only_their_own() {
    let backend = daemon();
    let first = runner_on(did(1), &backend).await;
    let second = runner_on(did(4), &backend).await;
    first
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    second
        .create(request(did(2), lease(2)))
        .await
        .expect("created");

    let mine = first.list(None).await.expect("listed");
    assert_eq!(
        mine.containers
            .iter()
            .map(|c| c.lease)
            .collect::<Vec<LeaseId>>(),
        vec![lease(1)],
        "the first runner sees its own"
    );
    let refusal = second.stop(&lease(1)).await.expect_err("not its container");
    assert_eq!(refusal.code, "not_found", "{refusal:?}");
    second.stop_owner(&did(2)).await.expect("stopped");
    assert_eq!(
        backend.state_of(&container_name(&did(1), &lease(1))),
        Some(ContainerState::Running),
        "the second runner's owner stop left the first node's job alone"
    );
    assert_eq!(
        backend.state_of(&container_name(&did(4), &lease(2))),
        Some(ContainerState::Exited),
        "and stopped its own"
    );
}

#[tokio::test]
async fn e3b_14_the_runner_checks_the_node_label_even_if_the_daemon_filter_fails() {
    let backend = daemon();
    let first = runner_on(did(1), &backend).await;
    let second = runner_on(did(4), &backend).await;
    first
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    second
        .create(request(did(2), lease(2)))
        .await
        .expect("created");
    backend.ignore_label_filter();
    let mine = first.list(None).await.expect("listed");
    assert_eq!(mine.containers.len(), 1, "only its own: {mine:?}");
    let owned = first.list(Some(&did(2))).await.expect("listed");
    assert_eq!(
        owned.containers.len(),
        1,
        "only its own for the owner: {owned:?}"
    );
    first.stop_owner(&did(2)).await.expect("stopped");
    assert_eq!(
        backend.state_of(&container_name(&did(4), &lease(2))),
        Some(ContainerState::Running),
        "another node's job is never stopped"
    );
}

#[tokio::test]
async fn e3b_14_the_runner_refuses_to_start_on_a_daemon_it_cannot_trust() {
    let good = FakeBackend::good_daemon();
    let cases = [
        (
            {
                let mut d = good.clone();
                d.live_restore = true;
                d
            },
            StartError::LiveRestoreOn,
        ),
        (
            {
                let mut d = good.clone();
                d.cgroup_version = 1;
                d
            },
            StartError::CgroupVersion(1),
        ),
        (
            {
                let mut d = good.clone();
                d.cgroup_driver = "cgroupfs".to_owned();
                d
            },
            StartError::CgroupDriver("cgroupfs".to_owned()),
        ),
        (
            {
                let mut d = good.clone();
                d.security_options = vec!["name=rootless".to_owned(), "name=apparmor".to_owned()];
                d
            },
            StartError::NoSeccomp,
        ),
    ];
    for (daemon, wanted) in cases {
        let backend = FakeBackend::new();
        backend.set_daemon(daemon);
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let result = Runner::start(config, backend.clone(), FakeCgroup::new(&backend)).await;
        assert_eq!(result.err(), Some(wanted.clone()), "refused: {wanted}");
    }
    let backend = FakeBackend::new();
    backend.go_down();
    let config = RunnerConfig {
        node: node(),
        lease_bridge: BRIDGE.to_owned(),
        ceilings: Ceilings::DEFAULT,
    };
    let result = Runner::start(config, backend.clone(), FakeCgroup::new(&backend)).await;
    assert_eq!(
        result.err(),
        Some(StartError::DaemonUnavailable),
        "unreachable"
    );
}

#[tokio::test]
async fn e3b_22_an_unreachable_daemon_is_never_reported_as_stopped() {
    let backend = daemon();
    let runner = runner_on(node(), &backend).await;
    runner
        .create(request(did(2), lease(1)))
        .await
        .expect("created");
    backend.go_down();
    let refusal = runner.stop_owner(&did(2)).await.expect_err("unknown");
    assert_eq!(
        (refusal.status, refusal.code),
        (503, "daemon_unavailable"),
        "{refusal:?}"
    );
    let refusal = runner.list(Some(&did(2))).await.expect_err("unknown");
    assert_eq!(
        refusal.status, 503,
        "a list never answers empty when it cannot ask"
    );
}

// ------------------------------------------------ Step 4f, slice 3: egress

const EGRESS_BRIDGE: &str = "/bridge/egress";

/// A bridge directory of the kind the host prepares: ours, 0755.
fn local_bridge() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    dir
}

async fn runner_with_egress_bridge(
    backend: &FakeBackend,
    bridge: Option<&std::path::Path>,
) -> Arc<Runner<FakeBackend, FakeCgroup>> {
    let config = RunnerConfig {
        node: node(),
        lease_bridge: BRIDGE.to_owned(),
        ceilings: Ceilings::DEFAULT,
    };
    Arc::new(
        Runner::start(config, backend.clone(), FakeCgroup::new(backend))
            .await
            .expect("the fake daemon passes the start checks")
            .with_egress_bridge(
                bridge.map(|local| crate::egress_dir::EgressBridge::new(EGRESS_BRIDGE, local)),
            ),
    )
}

/// SJ95: a create that carries `egress` gets one more read-only mount, built
/// from the runner's own bridge and the lease identifier, at
/// `/run/stratum-egress`, the profile label `job/2` and still no network; a
/// create that does not carry it is the profile it always was.
#[tokio::test]
async fn sj95_a_create_with_egress_mounts_the_leases_egress_directory_read_only() {
    let backend = daemon();
    let local = local_bridge();
    let runner = runner_with_egress_bridge(&backend, Some(local.path())).await;
    let mut with = request(did(2), lease(1));
    with.egress = true;
    runner.create(with).await.expect("created");
    runner
        .create(request(did(2), lease(2)))
        .await
        .expect("created");
    let specs = backend.created_specs();
    assert_eq!(specs.len(), 2);
    let (with, without) = (&specs[0], &specs[1]);

    assert_eq!(
        with.mounts.len(),
        2,
        "the lease directory and the egress one"
    );
    let egress = with
        .mounts
        .iter()
        .find(|mount| mount.target == "/run/stratum-egress")
        .expect("the egress mount");
    assert_eq!(
        egress.source,
        format!("{EGRESS_BRIDGE}/{}", "01".repeat(16))
    );
    assert!(egress.read_only, "read-only");
    assert_eq!(
        with.mounts
            .iter()
            .filter(|mount| mount.source.starts_with(BRIDGE))
            .count(),
        1,
        "the lease bridge is still mounted once, and its directory alone"
    );
    assert_eq!(with.network_mode, "none", "no network of its own");
    assert_eq!(
        with.labels.get("org.stratum.profile").map(String::as_str),
        Some("job/2")
    );

    assert_eq!(without.mounts.len(), 1, "no egress mount without egress");
    assert!(without
        .mounts
        .iter()
        .all(|mount| !mount.source.contains("egress")));
    assert_eq!(
        without
            .labels
            .get("org.stratum.profile")
            .map(String::as_str),
        Some("job/1")
    );
}

/// SJ95: a runner started without `--egress-bridge` refuses a create that
/// asks for egress, and creates nothing.
#[tokio::test]
async fn sj95_a_create_with_egress_is_refused_by_a_runner_without_a_bridge() {
    let backend = daemon();
    let runner = runner_with_egress_bridge(&backend, None).await;
    let mut asked = request(did(2), lease(1));
    asked.egress = true;
    let refused = runner.create(asked).await.expect_err("refused");
    assert_eq!(refused.status, 409);
    assert_eq!(creates(&backend), 0, "nothing was created");
    // A create without egress is unaffected.
    runner
        .create(request(did(2), lease(2)))
        .await
        .expect("created");
}

/// SJ119: a create with egress over a lease entry that is a symlink is
/// refused and creates nothing, whatever the link points at.
#[tokio::test]
async fn sj119_a_create_with_egress_over_a_symlinked_entry_is_refused_and_creates_nothing() {
    let backend = daemon();
    let local = local_bridge();
    let runner = runner_with_egress_bridge(&backend, Some(local.path())).await;
    let elsewhere = tempfile::tempdir().expect("tempdir");
    std::os::unix::fs::symlink(elsewhere.path(), local.path().join(lease(1).to_hex()))
        .expect("symlink");
    let mut asked = request(did(2), lease(1));
    asked.egress = true;
    let refused = runner.create(asked).await.expect_err("refused");
    assert_eq!(refused.status, 409);
    assert_eq!(creates(&backend), 0, "nothing was created");
}

/// SJ119: `prepare_egress` is refused without a bridge, and with one makes
/// the lease's directory, again and again, before any create.
#[tokio::test]
async fn sj119_prepare_is_refused_without_a_bridge_and_answers_once_it_has_one() {
    let backend = daemon();
    let none = runner_with_egress_bridge(&backend, None).await;
    assert_eq!(
        none.prepare_egress(&lease(1))
            .expect_err("no bridge")
            .status,
        409
    );

    let local = local_bridge();
    let runner = runner_with_egress_bridge(&backend, Some(local.path())).await;
    runner.prepare_egress(&lease(1)).expect("made");
    runner.prepare_egress(&lease(1)).expect("again");
    assert!(local.path().join(lease(1).to_hex()).is_dir());
    assert_eq!(creates(&backend), 0, "no container for a prepare");
}

/// SJ95: the source is the runner's own bridge and the lease; nothing in
/// the request can change it, because the request carries a boolean.
#[test]
fn sj95_the_request_carries_a_boolean_and_no_path() {
    let mut value = super::request_json(did(2), lease(1));
    assert!(value.get("egress").is_none(), "false is not serialised");
    value["egress"] = serde_json::json!("/etc");
    assert!(serde_json::from_value::<stratum_work_wire::runner::CreateRequest>(value).is_err());
    let mut value = super::request_json(did(2), lease(1));
    value["egress"] = serde_json::json!(true);
    value["egress_source"] = serde_json::json!("/etc");
    assert!(serde_json::from_value::<stratum_work_wire::runner::CreateRequest>(value).is_err());
}

// ------------------------------------------------ Issue 129: the start gate

mod start_gate {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use stratum_node_core::ErrorCode;
    use stratum_work_wire::runner::{
        codes, container_name, ContainerState, GATE_TARGET, LABEL_PROFILE, PROFILE_VERSION,
        PROFILE_VERSION_EGRESS, PROFILE_VERSION_GATED, RELEASE_DIR_TARGET,
    };

    use super::{daemon, did, image, kills, lease, node, request, stops, BRIDGE};
    use crate::fake::{FakeBackend, FakeCall, FakeCgroup, LimitsMode};
    use crate::profile::build_spec;
    use crate::service::{Runner, RunnerConfig};
    use crate::start_gate::StartGate;
    use crate::validate::Ceilings;

    const SHIM: &str = "/opt/stratum/stratum-start-gate";

    struct Held {
        backend: FakeBackend,
        runner: Arc<Runner<FakeBackend, FakeCgroup>>,
        dir: tempfile::TempDir,
        ran: Arc<Mutex<Vec<String>>>,
    }

    impl Held {
        fn marker(&self, byte: u8) -> PathBuf {
            self.dir.path().join(lease(byte).to_hex()).join("go")
        }

        fn payload_ran(&self) -> bool {
            !self.ran.lock().expect("lock").is_empty()
        }
    }

    async fn held_with(backend: FakeBackend) -> Held {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
        backend.set_image_command(&image(1), &["/app/run"], &["--serve"]);
        let ran = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&ran);
        backend.set_program(move |spec| {
            seen.lock().expect("lock").push(spec.name.clone());
            Some(0)
        });
        super::super::capture_logs();
        let config = RunnerConfig {
            node: node(),
            lease_bridge: BRIDGE.to_owned(),
            ceilings: Ceilings::DEFAULT,
        };
        let gate = StartGate::new(SHIM, dir.path()).with_verify_window(Duration::from_millis(60));
        let runner = Arc::new(
            Runner::start(config, backend.clone(), FakeCgroup::new(&backend))
                .await
                .expect("the fake daemon passes the start checks")
                .with_start_gate(Some(gate)),
        );
        Held {
            backend,
            runner,
            dir,
            ran,
        }
    }

    async fn held() -> Held {
        held_with(daemon()).await
    }

    #[tokio::test]
    async fn g129_a_gated_create_answers_held_and_writes_no_marker() {
        let h = held().await;
        let created = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        assert!(created.held, "{created:?}");
        assert!(created.limits_verified, "verified");
        assert_eq!(created.state, ContainerState::Running, "running");
        assert!(!h.marker(1).exists(), "no marker");
        assert!(!h.payload_ran(), "the payload has not run");
        let spec = &h.backend.created_specs()[0];
        assert_eq!(
            spec.entrypoint,
            vec![GATE_TARGET],
            "the gate is the entrypoint"
        );
        assert_eq!(
            spec.cmd,
            vec!["/app/run", "--serve"],
            "the image's own command"
        );
        assert_eq!(spec.labels[LABEL_PROFILE], PROFILE_VERSION_GATED, "job/3");
        let targets: Vec<&str> = spec.mounts.iter().map(|m| m.target.as_str()).collect();
        assert!(targets.contains(&GATE_TARGET), "{targets:?}");
        assert!(targets.contains(&RELEASE_DIR_TARGET), "{targets:?}");
        assert!(
            spec.mounts.iter().all(|m| m.read_only),
            "every mount is read-only"
        );
    }

    #[tokio::test]
    async fn g129_a_mismatch_while_held_kills_before_release() {
        let h = held().await;
        h.backend.set_limits(LimitsMode::SwapUnlimited);
        let created = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("answered");
        assert!(!created.limits_verified, "not verified");
        assert!(!created.held, "not held");
        assert_eq!(created.state, ContainerState::Exited, "killed");
        assert_eq!(kills(&h.backend), 1, "one kill");
        assert!(!h.marker(1).exists(), "no marker");
        assert!(!h.payload_ran(), "no payload side effect");
    }

    #[tokio::test]
    async fn g129_release_writes_the_marker_once_and_is_idempotent() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let first = h.runner.release(&lease(1)).await.expect("released");
        assert_eq!(first.state, ContainerState::Running, "running");
        assert!(h.marker(1).exists(), "the marker is written");
        let written = std::fs::metadata(h.marker(1))
            .and_then(|meta| meta.modified())
            .expect("mtime");
        let second = h.runner.release(&lease(1)).await.expect("again");
        assert_eq!(first, second, "the same answer");
        let again = std::fs::metadata(h.marker(1))
            .and_then(|meta| meta.modified())
            .expect("mtime");
        assert_eq!(written, again, "the second release wrote nothing");
        assert_eq!(kills(&h.backend), 0, "nothing killed");
    }

    #[tokio::test]
    async fn g129_stopping_a_held_container_kills_it_and_a_released_one_is_stopped() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        h.runner.stop(&lease(1)).await.expect("stopped");
        assert_eq!(kills(&h.backend), 1, "a held container is killed at once");
        assert_eq!(
            stops(&h.backend),
            0,
            "no grace period for a payload that never ran"
        );
        assert!(!h.payload_ran(), "no payload");

        h.runner
            .create(request(did(2), lease(2)))
            .await
            .expect("created");
        h.runner.release(&lease(2)).await.expect("released");
        h.runner.stop(&lease(2)).await.expect("stopped");
        assert_eq!(kills(&h.backend), 1, "a released one is not killed");
        assert_eq!(stops(&h.backend), 1, "it is stopped with the grace period");
    }

    #[tokio::test]
    async fn g129_stopping_an_owner_kills_its_held_containers() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        h.runner.stop_owner(&did(2)).await.expect("owner stopped");
        assert_eq!(kills(&h.backend), 1, "killed");
        assert_eq!(stops(&h.backend), 0, "not stopped with the grace period");
    }

    #[tokio::test]
    async fn g129_a_gate_directory_that_cannot_be_read_does_not_make_a_released_job_held() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        h.runner.release(&lease(1)).await.expect("released");
        let moved = h.dir.path().with_extension("moved");
        std::fs::rename(h.dir.path(), &moved).expect("moved away");
        let stopped = h.runner.stop(&lease(1)).await;
        std::fs::rename(&moved, h.dir.path()).expect("moved back");
        stopped.expect("stopped");
        assert_eq!(kills(&h.backend), 0, "not killed");
        assert_eq!(stops(&h.backend), 1, "stopped with the grace period");
    }

    #[tokio::test]
    async fn g129_a_resend_after_a_kill_on_mismatch_is_refused_not_answered_released() {
        let h = held().await;
        let created = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let id = crate::backend::ContainerId::parse(&created.id).expect("an ID");
        h.backend.set_cgroup_mode(&id, LimitsMode::Withhold);
        h.runner
            .release(&lease(1))
            .await
            .expect_err("the limits do not match");
        let again = h.runner.release(&lease(1)).await.expect_err("resend");
        assert_eq!(again.status, 409, "{again:?}");
        assert!(!h.marker(1).exists(), "no marker");
    }

    #[tokio::test]
    async fn g129_the_list_marks_a_held_container_until_it_is_released() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let held_now = h.runner.list(Some(&did(2))).await.expect("listed");
        assert!(held_now.containers[0].held, "held before release");
        h.runner.release(&lease(1)).await.expect("released");
        let after = h.runner.list(Some(&did(2))).await.expect("listed");
        assert!(!after.containers[0].held, "not held after release");
    }

    #[tokio::test]
    async fn g129_release_with_mismatched_limits_kills_and_writes_no_marker() {
        let h = held().await;
        let created = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let id = crate::backend::ContainerId::parse(&created.id).expect("an ID");
        h.backend.set_cgroup_mode(&id, LimitsMode::Withhold);
        let refused = h
            .runner
            .release(&lease(1))
            .await
            .expect_err("the limits no longer match");
        assert_eq!(refused.code, codes::CONFLICT, "{refused:?}");
        assert_eq!(kills(&h.backend), 1, "killed");
        assert!(!h.marker(1).exists(), "no marker");
        assert!(!h.payload_ran(), "no payload side effect");
    }

    #[tokio::test]
    async fn g129_resume_of_a_running_unreleased_container_stays_held() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let again = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("resumed");
        assert!(again.held, "still held");
        assert!(again.limits_verified, "verified again");
        assert_eq!(again.state, ContainerState::Running, "running");
        assert!(!h.marker(1).exists(), "no marker");
        assert_eq!(h.backend.created_specs().len(), 1, "no second container");
    }

    #[tokio::test]
    async fn g129_resume_of_a_released_container_does_not_release_again() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        h.runner.release(&lease(1)).await.expect("released");
        let again = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("resumed");
        assert!(!again.held, "nothing left to release");
        assert!(again.limits_verified, "verified");
        assert_eq!(again.state, ContainerState::Running, "running");
        assert_eq!(h.backend.created_specs().len(), 1, "no second container");
        let starts = h
            .backend
            .calls()
            .iter()
            .filter(|call| matches!(call, FakeCall::Start(_)))
            .count();
        assert_eq!(starts, 1, "started once");
    }

    #[tokio::test]
    async fn g129_resume_of_a_created_container_starts_it_and_holds_it() {
        let h = held().await;
        let mut spec = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
        crate::profile::mount_gate(&mut spec, &h.runner_gate(), &lease(1));
        h.backend.adopt(spec, ContainerState::Created);
        let created = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("resumed");
        assert!(created.held, "held after the start");
        assert_eq!(created.state, ContainerState::Running, "running");
        assert!(!h.marker(1).exists(), "no marker");
    }

    #[tokio::test]
    async fn g129_resume_of_an_exited_unreleased_container_reports_no_payload_run() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        assert!(h.backend.exit(&container_name(&node(), &lease(1)), 137));
        let again = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("answered");
        assert_eq!(again.state, ContainerState::Exited, "exited");
        assert!(!again.held, "nothing to release");
        assert!(!again.limits_verified, "the existing exited answer");
        assert!(!h.marker(1).exists(), "never released");
        assert!(!h.payload_ran(), "the payload never ran");
    }

    #[tokio::test]
    async fn g129_resume_of_an_exited_released_container_is_not_limits_not_applied() {
        let h = held().await;
        h.runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        h.runner.release(&lease(1)).await.expect("released");
        assert!(h.backend.exit(&container_name(&node(), &lease(1)), 0));
        let again = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect("answered");
        assert_eq!(again.state, ContainerState::Exited, "exited");
        assert!(again.released, "the payload was released: {again:?}");
        assert!(again.limits_verified, "the limits were read before release");
        assert!(!again.held, "nothing to release");
        assert_eq!(h.backend.created_specs().len(), 1, "no second container");
    }

    #[tokio::test]
    async fn g129_a_fresh_create_refuses_a_lease_directory_that_already_holds_go() {
        let h = held().await;
        let gate = h.runner_gate();
        gate.prepare(&lease(1)).expect("directory");
        assert!(gate.release(&lease(1)).expect("marker"), "written");
        let refused = h
            .runner
            .create(request(did(2), lease(1)))
            .await
            .expect_err("a stale marker would start the payload unverified");
        assert_eq!(refused.status, 409, "{refused:?}");
        assert!(h.backend.created_specs().is_empty(), "nothing created");
    }

    #[tokio::test]
    async fn g129_a_job1_profile_container_is_refused_container_identity_conflict_and_never_started(
    ) {
        for egress in [false, true] {
            let h = held().await;
            let mut older = build_spec(&node(), BRIDGE, &request(did(2), lease(1)));
            if egress {
                crate::profile::mount_egress(&mut older, "/bridge/egress/x");
            }
            let version = older.labels[LABEL_PROFILE].clone();
            assert_eq!(
                version,
                if egress {
                    PROFILE_VERSION_EGRESS
                } else {
                    PROFILE_VERSION
                },
                "the older profile"
            );
            h.backend.adopt(older, ContainerState::Created);
            let mut asked = request(did(2), lease(1));
            asked.egress = false;
            let refused = h.runner.create(asked).await.expect_err("another identity");
            assert_eq!(
                refused.code,
                ErrorCode::CONTAINER_IDENTITY_CONFLICT.as_str(),
                "egress {egress}"
            );
            assert!(
                !h.backend
                    .calls()
                    .iter()
                    .any(|call| matches!(call, FakeCall::Start(_))),
                "egress {egress}: never started"
            );
        }
    }

    #[tokio::test]
    async fn g129_an_image_with_no_command_is_refused() {
        let backend = daemon();
        let h = held_with(backend).await;
        // `image(2)` declares no command; its volume would refuse first, so
        // use a third image.
        h.backend.add_image(&image(3), &[]);
        let mut asked = request(did(2), lease(1));
        asked.image_id = image(3);
        let refused = h.runner.create(asked).await.expect_err("nothing to run");
        assert_eq!(refused.code, codes::IMAGE_HAS_NO_COMMAND, "{refused:?}");
        assert_eq!(refused.status, 409, "a conflict");
        assert!(h.backend.created_specs().is_empty(), "nothing created");
    }

    #[tokio::test]
    async fn g129_release_of_a_runner_without_the_gate_is_refused() {
        let backend = daemon();
        let runner = super::runner_on(node(), &backend).await;
        runner
            .create(request(did(2), lease(1)))
            .await
            .expect("created");
        let refused = runner.release(&lease(1)).await.expect_err("no gate");
        assert_eq!(refused.code, codes::NOT_GATED, "{refused:?}");
        let h = held().await;
        let refused = h.runner.release(&lease(9)).await.expect_err("no container");
        assert_eq!(refused.code, codes::NOT_FOUND, "{refused:?}");
    }

    #[tokio::test]
    async fn g129_with_the_gate_off_create_is_unchanged() {
        let backend = daemon();
        backend.set_image_command(&image(1), &["/app/run"], &["--serve"]);
        let runner = super::runner_on(node(), &backend).await;
        let asked = request(did(2), lease(1));
        let wanted = build_spec(&node(), BRIDGE, &asked);
        let created = runner.create(asked).await.expect("created");
        assert!(!created.held, "not held");
        assert!(created.limits_verified, "verified");
        let got = &backend.created_specs()[0];
        assert!(got.entrypoint.is_empty(), "no entrypoint");
        assert!(got.cmd.is_empty(), "no command");
        assert_eq!(got.mounts, wanted.mounts, "the same mounts");
        assert_eq!(got.labels, wanted.labels, "the same labels");
        let json = serde_json::to_value(&created).expect("serialises");
        assert!(json.get("held").is_none(), "the answer is as it always was");
    }

    impl Held {
        fn runner_gate(&self) -> StartGate {
            StartGate::new(SHIM, self.dir.path())
        }
    }
}
