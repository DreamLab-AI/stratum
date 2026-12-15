//! Profiles and images: GD20 to GD22 and GD24 (the pods-only profile and the
//! full profile's flow), GD30 to GD32 (images). Everything runs against the
//! fake host; the fake's answers for `config --images` and `build` are read
//! from the compose files and the scripts, not observed, and nothing was
//! built or started by any test here.

mod common;

use std::fs;

use common::{host, options, run_agreeing, run_with, run_with_yes};
use std::path::Path;

use stratum_deploy::exec::ALLOWED_PROGRAMS;
use stratum_deploy::preflight::{ImageSource, Profile};
use stratum_deploy::stages::Options;
use stratum_deploy::state::Store;
use stratum_deploy::testing::ScriptedPrompter;
use stratum_deploy::testing::{pods_only_instance_text_in, FakeHost};

/// A healthy fake host for the pods-only profile: the instance file names the
/// overlay, and the release holds the overlay, a Dockerfile with pinned
/// inputs and the three checksum files, all readable as root may trust.
fn pods_host(root: &Path) -> FakeHost {
    let host = host(root);
    let release = root.join("release");
    let text = pods_only_instance_text_in(
        &root.join("state").to_string_lossy(),
        &release.to_string_lossy(),
    );
    host.with(|w| {
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    with_release_files(&host, root);
    host
}

/// Puts the release files the images stage reads into the fake.
fn with_release_files(host: &FakeHost, root: &Path) {
    let deploy = root.join("release/deploy");
    host.with(|w| {
        w.texts
            .insert(deploy.join("compose.pods-only.yml"), "services: {}\n".into());
        w.texts.insert(
            deploy.join("Dockerfile"),
            "# syntax=docker/dockerfile:1.29.0@sha256:aaaa\nFROM rust:1.99-slim-bookworm@sha256:bbbb AS tools\nFROM tools AS workspace\nFROM gcr.io/distroless/cc-debian12:nonroot@sha256:cccc AS gate\n".into(),
        );
        for (name, digest) in [
            ("cargo-auditable.sha256", "1111"),
            ("stratum-node-cli.sha256", "2222"),
            ("solid-pod-rs-server.sha256", "3333"),
        ] {
            w.texts
                .insert(deploy.join(name), format!("{digest}  {name}\n"));
        }
    });
}

fn pods_options() -> Options {
    Options {
        profile: Profile::PodsOnly,
        ..options()
    }
}

/// The `stratum-instance` arguments after the instance name, for each command of the log.
fn wrapper_calls(host: &stratum_deploy::testing::FakeHost) -> Vec<String> {
    host.log()
        .iter()
        .filter(|c| c.program_name() == "stratum-instance")
        .map(|c| {
            let skip = usize::from(c.args.first().is_some_and(|a| a == "forum"));
            c.args[skip..].join(" ")
        })
        .collect()
}

fn state_text(root: &std::path::Path) -> String {
    fs::read_to_string(common::state_path(root)).unwrap_or_default()
}

#[test]
fn gd20_a_pods_only_run_creates_no_tenant_account_and_runs_no_host_preparation() {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    let calls = wrapper_calls(&h);
    assert!(
        calls
            .iter()
            .all(|c| !c.starts_with("host ") && !c.starts_with("tenant ")),
        "no host script item and no tenant project command ran: {calls:?}"
    );
    assert!(
        !h.0.borrow().accounts.contains_key("stratum-jobs"),
        "no tenant account exists"
    );
    assert!(!h.0.borrow().prepared);
    // The only things that changed the host: the node account, and the node build.
    let changes: Vec<String> = h
        .mutations()
        .iter()
        .map(|c| {
            format!(
                "{} {}",
                c.program_name(),
                c.args.get(1).map_or("", String::as_str)
            )
        })
        .collect();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(changes[0].starts_with("useradd"), "{changes:?}");
    assert_eq!(changes[1], "stratum-instance node");
    assert!(h.0.borrow().node_images_built && !h.0.borrow().tenant_images_built);
    assert!(
        !run.out.contains("S4 host preparation"),
        "the stage is not announced: {}",
        run.out
    );
    assert!(
        run.out.contains("skips host preparation on purpose"),
        "{}",
        run.out
    );
    let state = state_text(tmp.path());
    assert!(
        state.contains("stage images done") && !state.contains("host_prepare"),
        "{state}"
    );
}

#[test]
fn gd20_a_pods_only_run_with_a_tenant_home_that_cannot_exist_still_passes_preflight() {
    // The instance file keeps its tenant lines (stratum-instance requires
    // them), but a pods-only run reads none of them.
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    h.with(|w| {
        let text = w.texts[std::path::Path::new("/etc/stratum/instances/forum.env")]
            .replace("STRATUM_TENANT_HOME=/home/stratum-jobs\n", "");
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    let mut opts = pods_options();
    opts.preflight_only = true;
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(!run.out.contains("tenant-home"), "{}", run.out);
    // The full profile on the same file fails, as before.
    let mut full = options();
    full.preflight_only = true;
    let err = run_agreeing(&h, tmp.path(), &full).result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
}

#[test]
fn gd20_the_profile_and_the_instance_file_must_agree_before_anything_runs() {
    let tmp = tempfile::tempdir().unwrap();
    // Pods-only on an instance file that does not name the overlay.
    let h = host(tmp.path());
    with_release_files(&h, tmp.path());
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("overlay-missing")
            && run
                .out
                .contains("STRATUM_NODE_OVERRIDES=compose.pods-only.yml"),
        "{}",
        run.out
    );
    assert!(h.mutations().is_empty(), "nothing changed");
    // The full profile on an instance file that names it.
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("overlay-unexpected"), "{}", run.out);
    assert_eq!(h.mutations(), Vec::new());
}

/// A pods-only run through S5 that is expected to stop there, with the
/// refusal text; nothing may have been built.
fn pods_run_stopped_in_s5(h: &FakeHost, root: &Path) -> String {
    let run = run_agreeing(h, root, &pods_options());
    let err = run.result.expect_err("the run stops in S5");
    assert_eq!(err.exit_code(), 1, "{}\n{}", err.message(), run.out);
    assert!(!h.0.borrow().node_images_built, "nothing was built");
    format!("{}\n{}", err.message(), run.out)
}

#[test]
fn gd20_a_compose_that_did_not_apply_the_overlays_tags_stops_the_build() {
    // An old Compose still leaves the proxy out (a plain `profiles` key) so the
    // image set is the pods-only one, and still replaces `command`; it merges
    // the node's volumes and the gate's networks. Only the resolved
    // configuration shows that, and the stage reads it before anything is built.
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    h.with(|w| w.compose_ignores_overlay = true);
    let text = pods_run_stopped_in_s5(&h, tmp.path());
    for want in [
        "/run/runner",
        "/run/proxy",
        "proxy-gate",
        "still has the work plane",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(
        !text.contains("--runner-socket"),
        "the flags were replaced, as Compose does: {text}"
    );
}

#[test]
fn gd20_another_overlay_that_puts_the_work_plane_back_stops_the_build() {
    // Preflight refuses the two overlays the repository ships that do this;
    // an overlay it does not know by name is caught by what it resolves to.
    for (leak, want) in [
        ("runner-flags", "--runner-socket"),
        ("egress-env", "STRATUM_EGRESS_SOCKET_DIR"),
        ("egress-service", "egress-jobs"),
        ("proxy-listen", "--proxy-listen"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let h = pods_host(tmp.path());
        h.with(|w| w.overlay_leaks = vec![leak.to_owned()]);
        let text = pods_run_stopped_in_s5(&h, tmp.path());
        assert!(text.contains(want), "{leak}: {text}");
    }
}

/// The federation overlay uses the same `!override` tag as pods-only, so the
/// full profile with it needs the same Compose floor; without it, the version
/// is not read at all.
#[test]
fn gd20_the_federation_overlay_needs_the_compose_floor_too() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let release = tmp.path().join("release");
    let text = format!(
        "{}STRATUM_NODE_OVERRIDES=compose.federation.yml\n",
        stratum_deploy::testing::instance_text_in(
            &tmp.path().join("state").to_string_lossy(),
            &release.to_string_lossy(),
        )
    );
    h.with(|w| {
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
        w.compose = Some("2.20.0".into());
    });
    with_release_files(&h, tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1, "{}", run.out);
    let text = format!("{err}\n{}", run.out);
    for want in ["compose.federation.yml", "2.24.4", "undefined"] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert!(
        !wrapper_calls(&h).iter().any(|c| c.contains("node build")),
        "nothing built"
    );
    // A node that does not layer it is not asked.
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.compose = Some("2.20.0".into()));
    let run = run_agreeing(&h, tmp.path(), &options());
    assert!(
        !wrapper_calls(&h).iter().any(|c| c.contains("node version")),
        "{}",
        run.out
    );
}

/// With the federation overlay named, the alias is on federation and the full
/// path is silent; left on node-edge (an override that merged the networks
/// the wrong way) it is said, and the build goes ahead.
#[test]
fn gd20_the_federation_shape_is_silent_and_a_misplaced_alias_is_said() {
    for (leak, said) in [(None, false), (Some("admin-alias-stays"), true)] {
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
        let release = tmp.path().join("release");
        let text = format!(
            "{}STRATUM_NODE_OVERRIDES=compose.federation.yml\n",
            stratum_deploy::testing::instance_text_in(
                &tmp.path().join("state").to_string_lossy(),
                &release.to_string_lossy(),
            )
        );
        h.with(|w| {
            w.texts
                .insert("/etc/stratum/instances/forum.env".into(), text);
            w.overlay_leaks = leak.into_iter().map(str::to_owned).collect();
        });
        with_release_files(&h, tmp.path());
        let run = run_agreeing(&h, tmp.path(), &options());
        run.result
            .unwrap_or_else(|e| panic!("a warning must not stop the run: {e}\n{}", run.out));
        assert_eq!(
            run.out.contains("node is on federation"),
            said,
            "{leak:?}: {}",
            run.out
        );
        assert!(!run.out.contains("shared with"), "{leak:?}: {}", run.out);
    }
}

/// An alias on node-pod, or a configuration that cannot be read, is said on
/// the screen too, and neither stops the build.
#[test]
fn gd20_an_alias_on_the_pod_network_and_an_unreadable_configuration_are_said() {
    for (leak, want) in [
        ("admin-alias-pod", "shared with pod"),
        ("config-unreadable", "could not be checked"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
        h.with(|w| w.overlay_leaks = vec![leak.into()]);
        let run = run_agreeing(&h, tmp.path(), &options());
        run.result
            .unwrap_or_else(|e| panic!("{leak} must not stop the run: {e}\n{}", run.out));
        assert!(run.out.contains(want), "{leak}: {}", run.out);
    }
}

/// Issue 123: an override that copies the node's command and keeps
/// `--listen 0.0.0.0:7460` is warned about on the screen, and does not stop
/// the build; the release's own `--listen` says nothing.
#[test]
fn gd20_a_node_listener_on_every_network_is_warned_about_not_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    h.with(|w| w.overlay_leaks = vec!["admin-listen-all".into()]);
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    run.result
        .unwrap_or_else(|e| panic!("a warning must not stop the run: {e}\n{}", run.out));
    for want in ["warning:", "0.0.0.0:7460", "node-admin-listener"] {
        assert!(run.out.contains(want), "{want}: {}", run.out);
    }
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(
        !run.out.contains("binds every network"),
        "no warning for the release's own listener: {}",
        run.out
    );
}

#[test]
fn gd20_the_resolved_project_is_read_before_the_build_and_in_a_dry_run() {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    let calls = wrapper_calls(&h);
    let position = |what: &str| {
        calls
            .iter()
            .position(|c| c == what)
            .unwrap_or_else(|| panic!("{what} in {calls:?}"))
    };
    let (version, images, json, build) = (
        position("node version --short"),
        position("node config --images"),
        position("node config --format json"),
        position("node build"),
    );
    assert!(
        version < images && images < json && json < build,
        "{calls:?}"
    );
    // A dry run on a host that has the node account reads the same and builds nothing.
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    h.with(|w| {
        w.accounts.insert(
            "stratum-node".into(),
            stratum_deploy::testing::clean_account(900),
        );
    });
    let mut opts = pods_options();
    opts.dry_run = true;
    h.with(|w| w.overlay_leaks = vec!["egress-env".into()]);
    let run = run_agreeing(&h, tmp.path(), &opts);
    let shown = format!(
        "{:?}\n{}",
        run.result.map_err(|e| e.message().to_owned()),
        run.out
    );
    assert!(shown.contains("STRATUM_EGRESS_SOCKET_DIR"), "{shown}");
    assert_eq!(h.mutations(), Vec::new());
}

#[test]
fn gd20_the_node_accounts_compose_must_read_the_overlays_tags() {
    // Asked of the node account through the wrapper, not of root: its own
    // plugin directories decide which Compose builds the images.
    for (version, ok) in [
        (Some("2.24.3"), false),
        (Some("2.9.9"), false),
        (Some("1.29.2"), false),
        (Some("2.24.4-rc.1"), false),
        (None, false),
        (Some("2.24.4"), true),
        (Some("v2.40.1"), true),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let h = pods_host(tmp.path());
        h.with(|w| w.compose = version.map(str::to_owned));
        if ok {
            let run = run_agreeing(&h, tmp.path(), &pods_options());
            run.result
                .unwrap_or_else(|e| panic!("{version:?}: {e}\n{}", run.out));
        } else {
            let text = pods_run_stopped_in_s5(&h, tmp.path());
            if version.is_some() {
                assert!(text.contains("2.24.4"), "{version:?}: {text}");
            }
        }
    }
}

#[test]
fn gd30_a_full_run_builds_the_node_project_then_the_runner_with_exactly_these_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    let calls = wrapper_calls(&h);
    let images: Vec<&str> = calls
        .iter()
        .map(String::as_str)
        .filter(|c| c.contains("config") && !c.contains("host") || c.ends_with(" build"))
        .collect();
    assert_eq!(
        images,
        [
            "node config --images",
            "node config --format json",
            "node config --images",
            "node config --format json",
            "node build",
            "tenant config --images",
            "tenant build"
        ],
        "the check, then the stage's own verify (each also reads the resolved configuration, for the listener warning), then each build"
    );
    // Every command is the checked wrapper or an allow-listed bare program.
    let wrapper = format!(
        "{}/release/deploy/host/stratum-instance",
        tmp.path().display()
    );
    for c in h.log() {
        assert!(
            c.program == wrapper || ALLOWED_PROGRAMS.contains(&c.program.as_str()),
            "{}",
            c.display()
        );
        if c.program == wrapper {
            assert_eq!(c.env.len(), 1, "only STRATUM_INSTANCE_DIR: {}", c.display());
        }
    }
    assert!(
        h.log()
            .iter()
            .filter(|c| c.args.get(2).is_some_and(|a| a == "build"))
            .all(|c| c.mutates),
        "a build is a command that changes the host, so a dry run refuses it"
    );
    let state = state_text(tmp.path());
    assert!(state.contains("stage images done"), "{state}");
}

#[test]
fn gd30_the_build_text_lists_the_pinned_inputs_the_estimate_and_the_missing_cap_before_the_question(
) {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &pods_options());
    run.result.unwrap();
    let from = run.out.find("S5 images").expect("the stage is announced");
    let stage = &run.out[from..];
    for needle in [
        "BuildKit frontend: docker/dockerfile:1.29.0@sha256:aaaa",
        "base image: rust:1.99-slim-bookworm@sha256:bbbb",
        "base image: gcr.io/distroless/cc-debian12:nonroot@sha256:cccc",
        "deploy/cargo-auditable.sha256: 1111  cargo-auditable.sha256",
        "deploy/stratum-node-cli.sha256: 2222",
        "deploy/solid-pod-rs-server.sha256: 3333",
        "30 to 90 minutes",
        "not measured",
        "nothing caps the build's memory",
        "must already be running",
        "forum node build",
    ] {
        let at = stage
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?}:\n{stage}"));
        let question = stage.find("Run these commands?").expect("the question");
        assert!(at < question, "{needle:?} comes before the question");
    }
    // A pinned input appears once, however many stages use it.
    assert_eq!(stage.matches("base image: rust:1.99").count(), 1);
}

#[test]
fn gd30_a_dry_run_reads_the_configuration_and_builds_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let mut opts = pods_options();
    opts.dry_run = true;
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.mutations().is_empty(), "{:?}", h.mutations());
    assert!(!h.0.borrow().node_images_built);
    assert!(run.out.contains("forum node build"), "the command is shown");
    assert!(
        wrapper_calls(&h)
            .iter()
            .any(|c| c == "node version --short"),
        "the node account's Compose is asked first, which a dry run may do (on a fresh host the account does not exist yet, so nothing more can be read)"
    );
    assert!(!common::state_path(tmp.path()).exists());
}

#[test]
fn gd30_without_a_daemon_for_the_node_account_the_build_fails_with_a_remedy_and_nothing_else_runs()
{
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.node_daemon = false);
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        run.out.contains("Cannot connect to the Docker daemon"),
        "{}",
        run.out
    );
    assert!(
        run.out
            .contains("no running rootless Docker daemon, which this flow does not make yet"),
        "{}",
        run.out
    );
    let calls = wrapper_calls(&h);
    assert!(
        calls.iter().all(|c| !c.starts_with("tenant build")),
        "the runner image is not built after the node project failed: {calls:?}"
    );
    assert!(state_text(tmp.path()).contains("stage images failed"));
}

#[test]
fn gd30_the_image_stage_never_claims_drift_and_asks_again_only_with_yes_or_a_person() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    // `--yes` answers the two plain questions; no terminal is needed.
    let before = h.mutations().len();
    let again = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    again
        .result
        .unwrap_or_else(|e| panic!("{e}\n{}", again.out));
    assert_eq!(h.mutations().len(), before + 2);
    assert!(!again.out.contains("DRIFT"));
    // Without --yes and without a terminal it stops before the build.
    let before = h.mutations().len();
    let stopped = run_with(&h, tmp.path(), &options(), ScriptedPrompter::none());
    assert_eq!(stopped.result.unwrap_err().exit_code(), 3);
    assert_eq!(h.mutations().len(), before, "nothing was built");
}

#[test]
fn gd31_pulled_images_are_refused_before_anything_is_fetched() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.images = ImageSource::Pull;
    let run = run_agreeing(&h, tmp.path(), &opts);
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        run.out.contains("No Stratum image is published")
            && run.out.contains("Nothing was fetched")
            && run.out.contains("unqualified tag"),
        "{}",
        run.out
    );
    assert!(h.mutations().is_empty(), "{:?}", h.mutations());
    assert!(
        !common::state_path(tmp.path()).exists(),
        "no state was written"
    );
    // Only the read-only instance check ran: no docker, no fetch, no build.
    assert_eq!(
        wrapper_calls(&h),
        ["check"],
        "only the read-only instance check ran"
    );
}

#[test]
fn gd32_archives_are_loaded_only_if_their_digest_matches_and_loading_is_not_built() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files
            .insert("/srv/in/node-images.tar".into(), ("cc".repeat(32), None));
    });
    let mut opts = options();
    opts.images = ImageSource::Archive;
    // No archive given.
    let err = run_agreeing(&h, tmp.path(), &opts).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    // A wrong digest names both and is never loaded.
    opts.archives = vec![stratum_deploy::preflight::Artifact {
        path: "/srv/in/node-images.tar".into(),
        sha256: "dd".repeat(32),
    }];
    let bad = run_agreeing(&h, tmp.path(), &opts);
    let err = bad.result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        err.message().contains(&"cc".repeat(32)) && err.message().contains(&"dd".repeat(32)),
        "{}",
        err.message()
    );
    // A missing file.
    opts.archives[0].path = "/srv/in/absent.tar".into();
    assert_eq!(
        run_agreeing(&h, tmp.path(), &opts)
            .result
            .unwrap_err()
            .exit_code(),
        1
    );
    // A matching digest is confirmed, and then the flow says it cannot load.
    opts.archives[0] = stratum_deploy::preflight::Artifact {
        path: "/srv/in/node-images.tar".into(),
        sha256: "cc".repeat(32),
    };
    let ok = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(ok.result.unwrap_err().exit_code(), 3);
    assert!(
        ok.out.contains("matches") && ok.out.contains("Nothing was loaded"),
        "{}",
        ok.out
    );
    assert!(h.mutations().is_empty(), "no command changed the host");
}

#[test]
fn gd24_a_host_below_the_full_minimum_is_told_which_profile_fits_and_that_it_cannot_be_deployed_yet(
) {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.memory = 2 * 1024 * 1024 * 1024);
    let mut opts = options();
    opts.images = ImageSource::Archive;
    let run = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("cannot deploy it here yet") && !run.out.contains("--profile pods-only"),
        "{}",
        run.out
    );
    assert_eq!(h.mutations(), Vec::new());
}

#[test]
fn gd20_the_real_state_store_records_the_images_stage_by_name() {
    // The stage id is part of the state file's format.
    assert_eq!(stratum_deploy::stages::Stage::Images.id(), "images");
    assert_eq!(
        stratum_deploy::stages::stages_for(Profile::PodsOnly).len() + 1,
        stratum_deploy::stages::stages_for(Profile::Full).len()
    );
    let _ = Store::new(std::path::Path::new("/nonexistent"), 0);
}

#[test]
fn gd30_other_overlays_may_add_images_and_the_stage_says_which() {
    // compose.memory.yml adds a service; that is legitimate for either
    // profile, so the stage requires the profile's images and allows more,
    // and says which. (compose.egress.yml is another matter: for pods-only
    // it is refused, in preflight and from the resolved configuration.)
    for profile in [Profile::Full, Profile::PodsOnly] {
        let tmp = tempfile::tempdir().unwrap();
        let h = if profile == Profile::Full {
            host(tmp.path())
        } else {
            pods_host(tmp.path())
        };
        h.with(|w| w.extra_node_images = vec!["ruvnet/ruvector-postgres".into()]);
        let opts = if profile == Profile::Full {
            options()
        } else {
            pods_options()
        };
        let run = run_agreeing(&h, tmp.path(), &opts);
        run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
        assert!(
            run.out
                .contains("other overlays also build: ruvnet/ruvector-postgres"),
            "{}",
            run.out
        );
        assert!(h.0.borrow().node_images_built);
    }
}

#[test]
fn gd30_on_a_fresh_host_a_dry_run_reads_what_it_can_and_does_not_fail() {
    // Before the node account exists the wrapper cannot run Compose as it
    // (`user stratum-node does not exist`), so the configuration cannot be read
    // yet; a dry run says so and goes on to show the commands.
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.dry_run = true;
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(
        run.out.contains("Compose configuration cannot be read yet")
            && run.out.contains("user stratum-node does not exist"),
        "{}",
        run.out
    );
    assert!(run.out.contains("forum node build"));
}

#[test]
fn gd30_a_daemon_socket_that_is_not_the_accounts_stops_the_build_with_a_remedy() {
    // The example instance file names a tenant socket for user ID 990; the
    // wrapper honours it, so a tenant account with another ID has no daemon there.
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        let text = format!(
            "{}STRATUM_TENANT_DOCKER_SOCKET=/run/user/990/docker.sock\n",
            w.texts[Path::new("/etc/stratum/instances/forum.env")]
        );
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out
            .contains("Cannot connect to the Docker daemon of the tenant account")
            && run.out.contains("names a socket that is not the account's"),
        "{}",
        run.out
    );
    assert!(h.0.borrow().node_images_built && !h.0.borrow().tenant_images_built);
}

#[test]
fn gd20_a_pods_only_run_needs_no_extras_archive_or_slirp4netns_yet_and_still_checks_them_when_given(
) {
    let tmp = tempfile::tempdir().unwrap();
    let h = pods_host(tmp.path());
    let mut opts = pods_options();
    opts.extras = None;
    opts.slirp = None;
    opts.preflight_only = true;
    run_agreeing(&h, tmp.path(), &opts).result.unwrap();
    // The full profile still demands them.
    let mut full = options();
    full.extras = None;
    full.slirp = None;
    full.preflight_only = true;
    assert_eq!(
        run_agreeing(&host(tmp.path()), tmp.path(), &full)
            .result
            .unwrap_err()
            .exit_code(),
        1
    );
    // Given with a wrong digest, a pods-only run refuses them.
    let mut wrong = pods_options();
    wrong.preflight_only = true;
    wrong.extras.as_mut().unwrap().sha256 = "ee".repeat(32);
    let run = run_agreeing(&h, tmp.path(), &wrong);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("extras-checksum"), "{}", run.out);
}
