//! S3: the node account's own rootless Docker daemon (`stratum-host.sh
//! node-daemon`, through `stratum-instance`). Everything runs against the fake
//! host, whose answers for the three `node-daemon` commands are modelled from
//! the script's source, not observed on a host; `deploy/host/tests/
//! stratum-node-daemon-test.sh` runs the real script against stubs, and the
//! last test here keeps the words the flow parses in step with that script.

mod common;

use std::fs;
use std::path::Path;

use common::{host, options, run_agreeing, run_with, run_with_yes};
use stratum_deploy::preflight::Profile;
use stratum_deploy::stages::Options;
use stratum_deploy::testing::{FakeHost, ScriptedPrompter};

/// The `stratum-instance` arguments after the instance name, for each command of the log.
fn wrapper_calls(host: &FakeHost) -> Vec<String> {
    host.log()
        .iter()
        .filter(|c| c.program_name() == "stratum-instance")
        .map(|c| {
            let skip = usize::from(c.args.first().is_some_and(|a| a == "forum"));
            c.args[skip..].join(" ")
        })
        .collect()
}

fn node_daemon_calls(host: &FakeHost) -> Vec<String> {
    wrapper_calls(host)
        .into_iter()
        .filter(|c| c.starts_with("host node-daemon "))
        .collect()
}

fn position(calls: &[String], prefix: &str) -> usize {
    calls
        .iter()
        .position(|c| c.starts_with(prefix))
        .unwrap_or_else(|| panic!("no {prefix:?} in {calls:?}"))
}

/// A fresh host: no daemon for the node account, and lingering off.
fn fresh(root: &Path) -> FakeHost {
    let h = host(root);
    h.with(|w| {
        w.node_daemon = false;
        w.node_linger = false;
    });
    h
}

fn state_text(root: &Path) -> String {
    fs::read_to_string(common::state_path(root)).unwrap_or_default()
}

#[test]
fn s3_makes_the_daemon_on_a_fresh_host_before_host_preparation_and_the_build() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    let w = h.0.borrow();
    assert!(w.node_daemon && w.node_daemon_recorded && w.node_linger);
    drop(w);
    let calls = wrapper_calls(&h);
    // The order: look, dry run, change, look again; then S4; then the build.
    let check = position(&calls, "host node-daemon check");
    let dry = position(&calls, "host node-daemon prepare --rootless-extras");
    let real = calls
        .iter()
        .rposition(|c| c.starts_with("host node-daemon prepare"))
        .unwrap();
    let after = calls
        .iter()
        .rposition(|c| c.starts_with("host node-daemon check"))
        .unwrap();
    assert!(check < dry && dry < real && real < after, "{calls:?}");
    assert!(after < position(&calls, "host prepare"), "S3 before S4");
    assert!(
        position(&calls, "host prepare") < position(&calls, "node build"),
        "{calls:?}"
    );
    // The inputs travel with `prepare` and `check`, as options, with their digests.
    let prepare = &node_daemon_calls(&h)[1];
    assert!(
        prepare.contains(
            "--rootless-extras /srv/in/docker-rootless-extras-29.9.2.tgz --rootless-extras-sha256"
        ) && prepare.contains("--slirp4netns /srv/in/slirp4netns --slirp4netns-sha256"),
        "{prepare}"
    );
    assert!(state_text(tmp.path()).contains("stage node_daemon done"));
    assert!(run.out.contains("S3 rootless Docker for the node account"));
    // Only the node-daemon commands marked as changing the host changed it.
    let changing: Vec<String> = h
        .mutations()
        .iter()
        .filter(|c| c.args.iter().any(|a| a == "node-daemon"))
        .map(|c| c.args[1..].join(" "))
        .collect();
    assert_eq!(changing.len(), 1, "{changing:?}");
    assert!(
        changing[0].starts_with("host node-daemon prepare"),
        "{changing:?}"
    );
}

#[test]
fn s3_applies_to_the_pods_only_profile_too_and_host_preparation_still_does_not() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    let mut opts: Options = options();
    opts.profile = Profile::PodsOnly;
    let text = stratum_deploy::testing::pods_only_instance_text_in(
        &tmp.path().join("state").to_string_lossy(),
        &tmp.path().join("release").to_string_lossy(),
    );
    h.with(|w| {
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
        let deploy = tmp.path().join("release/deploy");
        w.texts.insert(
            deploy.join("compose.pods-only.yml"),
            "services: {}\n".into(),
        );
    });
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.0.borrow().node_daemon_recorded);
    let calls = wrapper_calls(&h);
    assert!(
        calls
            .iter()
            .all(|c| !c.starts_with("host prepare") && !c.starts_with("tenant ")),
        "{calls:?}"
    );
}

#[test]
fn s3_a_daemon_that_is_already_there_and_healthy_is_left_alone_and_nothing_is_run() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path()); // the default fake: a daemon made by hand, healthy
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let nd = node_daemon_calls(&h);
    assert_eq!(nd.len(), 1, "only the read-only check ran: {nd:?}");
    assert!(nd[0].starts_with("host node-daemon check"));
    assert!(
        h.mutations()
            .iter()
            .all(|c| !c.args.iter().any(|a| a == "node-daemon")),
        "{:?}",
        h.mutations()
    );
    assert!(!h.0.borrow().node_daemon_recorded);
}

#[test]
fn s3_a_daemon_that_is_there_and_fails_the_checks_is_refused_and_never_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.node_daemon_unhealthy = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1, "{}", run.out);
    // The script's own dry run says it would refuse; the stage stops there.
    assert!(
        err.message()
            .contains("dry run of node-daemon prepare failed")
            && err.message().contains("REFUSED"),
        "{}",
        err.message()
    );
    assert!(
        h.mutations()
            .iter()
            .all(|c| !c.args.iter().any(|a| a == "node-daemon")),
        "no changing node-daemon command ran"
    );
    let w = h.0.borrow();
    assert!(
        w.node_daemon && !w.node_daemon_recorded,
        "the daemon is untouched"
    );
}

#[test]
fn s3_a_daemon_this_command_made_whose_lingering_was_turned_off_is_refused_and_the_stage_says_how_to_go_on(
) {
    // The script fails the linger item for a daemon it recorded and never turns lingering
    // back on for a daemon that is there, so every run would refuse. The stage must stop
    // loudly with the one command that fixes it, not sit silently at S3.
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.node_daemon_recorded = true;
        w.node_linger = false;
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1, "{}", run.out);
    assert!(
        err.message().contains("loginctl enable-linger"),
        "{}",
        err.message()
    );
    assert!(
        h.mutations()
            .iter()
            .all(|c| !c.args.iter().any(|a| a == "node-daemon")),
        "nothing was changed: {:?}",
        h.mutations()
    );
    // A daemon someone else made is only warned about and the stage is done.
    let h2 = host(tmp.path());
    h2.with(|w| w.node_linger = false);
    let adopted = run_agreeing(&h2, tmp.path(), &options());
    adopted
        .result
        .unwrap_or_else(|e| panic!("{e}\n{}", adopted.out));
}

#[test]
fn s3_an_install_this_command_finished_is_never_started_again_after_a_disable() {
    // The tool finished on this run (the script records `nd-done` as soon as it does, even if
    // a later wait fails). Someone then stops and disables the daemon on purpose: the unit file
    // stays, the daemon is off, and the next run must refuse and not start it.
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    assert!(h.0.borrow().node_daemon_done);
    h.with(|w| {
        w.node_daemon = false;
        w.node_unit_left = true;
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert!(err.message().contains("REFUSED"), "{}", err.message());
    assert!(!h.0.borrow().node_daemon, "it was not started again");
}

#[test]
fn s3_a_finished_daemon_that_was_disabled_on_purpose_is_refused_and_stays_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.node_daemon_recorded = true;
        w.node_daemon_disabled = true;
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1, "{}", run.out);
    assert!(err.message().contains("REFUSED"), "{}", err.message());
    assert!(
        h.mutations()
            .iter()
            .all(|c| !c.args.iter().any(|a| a == "node-daemon")),
        "{:?}",
        h.mutations()
    );
    assert!(h.0.borrow().node_daemon_disabled);
}

#[test]
fn s3_lingering_is_typed_with_the_node_accounts_name_before_it_is_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    // Inputs: yes (run), yes, yes. Accounts: yes, the name. S3: yes (run), then a wrong name.
    let answers = ["yes", "yes", "yes", "yes", "stratum-node", "yes", "wrong"];
    let run = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&answers),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3, "{}", run.out);
    assert!(run
        .out
        .contains("would change the logind state of the node account `stratum-node`"));
    assert!(
        h.mutations().iter().all(|c| c.program_name() == "useradd"),
        "{:?}",
        h.mutations()
    );
    assert!(!h.0.borrow().node_linger);
}

#[test]
fn s3_yes_answers_the_plain_questions_but_never_the_typed_name_of_the_node_account() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    // --yes answers every plain yes/no question. Left for a person: the two questions that
    // confirm the public keys, the typed name that creates the account, and the typed
    // name that allows lingering (here a wrong one).
    let answers = ["yes", "yes", "stratum-node", "wrong"];
    let run = run_with_yes(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&answers),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3, "{}", run.out);
    assert!(!h.0.borrow().node_linger && !h.0.borrow().node_daemon);
    assert!(
        h.mutations().iter().all(|c| c.program_name() == "useradd"),
        "{:?}",
        h.mutations()
    );
}

#[test]
fn s3_when_lingering_is_already_on_and_there_is_no_daemon_no_typed_name_is_asked() {
    // Lingering on, no daemon: the script's dry run has no `loginctl` line, so the
    // flow asks only the general question and the stage goes ahead.
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_linger = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(
        !run.out.contains("would change the logind state"),
        "{}",
        run.out
    );
}

#[test]
fn s3_a_cgroup_the_script_cannot_read_stops_before_any_file_and_a_rerun_resumes() {
    // Controllers that are merely not delegated are a note, not a failure (the node
    // project sets no limit); what stops the stage is a user manager with no cgroup to read.
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_cgroups_unusable = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        run.out
            .contains("cannot read the node user's cgroup.controllers"),
        "{}",
        run.out
    );
    assert!(state_text(tmp.path()).contains("stage node_daemon failed"));
    // Lingering is on (the script turned it on before it looked), no file is installed, no daemon exists.
    assert!(h.0.borrow().node_linger && !h.0.borrow().node_daemon);
    assert!(!h.0.borrow().node_files_installed);
    // The cause is fixed; the rerun finishes the stage.
    h.with(|w| w.node_cgroups_unusable = false);
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    assert!(h.0.borrow().node_daemon);
    assert!(state_text(tmp.path()).contains("stage node_daemon done"));
}

#[test]
fn s3_a_setup_tool_that_fails_after_writing_its_unit_leaves_it_and_the_rerun_finishes_our_own() {
    // Upstream's tool writes the user unit and then starts the service, which is where it
    // most likely fails; the unit stays. This command recorded the install before running
    // the tool, so a rerun finishes it, and the flow's remedy says how to look at it.
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_setup_tool_fails = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("the setup tool failed"), "{}", run.out);
    {
        let w = h.0.borrow();
        assert!(
            w.node_files_installed && !w.node_daemon && w.node_unit_left && w.node_daemon_recorded
        );
    }
    assert!(
        run.out.contains("runuser -u <node account> --"),
        "the remedy shows how to act as a nologin account: {}",
        run.out
    );
    h.with(|w| w.node_setup_tool_fails = false);
    let again = run_agreeing(&h, tmp.path(), &options());
    again
        .result
        .unwrap_or_else(|e| panic!("{e}\n{}", again.out));
    assert!(h.0.borrow().node_daemon && !h.0.borrow().node_unit_left);
}

#[test]
fn s3_a_user_manager_that_cannot_be_reached_stops_before_the_tool_which_would_install_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_user_manager_unreachable = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("cannot be reached"), "{}", run.out);
    assert!(!h.0.borrow().node_daemon && !h.0.borrow().node_unit_left);
}

#[test]
fn s3_the_same_left_over_unit_with_no_record_is_someone_elses_and_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_unit_left = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 1, "{}", run.out);
    assert!(err.message().contains("REFUSED"), "{}", err.message());
    assert!(
        h.mutations()
            .iter()
            .all(|c| !c.args.iter().any(|a| a == "node-daemon")),
        "{:?}",
        h.mutations()
    );
}

#[test]
fn s3_a_wrong_digest_for_the_inputs_is_stopped_by_preflight_before_the_script_is_asked() {
    // The script checks the digests again (shell test `check_with_a_wrong_extras_digest...`);
    // here preflight, which runs first, refuses, and no node-daemon command runs at all.
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    let mut opts = options();
    opts.extras.as_mut().unwrap().sha256 = "ee".repeat(32);
    let run = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("extras-checksum"), "{}", run.out);
    assert!(!h.0.borrow().node_daemon);
    assert_eq!(node_daemon_calls(&h), Vec::<String>::new());
}

#[test]
fn s3_a_dry_run_runs_the_reads_and_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    let mut opts = options();
    opts.dry_run = true;
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.mutations().is_empty(), "{:?}", h.mutations());
    assert!(!h.0.borrow().node_daemon && !h.0.borrow().node_linger);
    // On a fresh host the node account is not there yet, so the script is not asked.
    assert!(
        node_daemon_calls(&h).is_empty(),
        "{:?}",
        node_daemon_calls(&h)
    );
    assert!(
        run.out
            .contains("host node-daemon prepare --rootless-extras"),
        "{}",
        run.out
    );
}

#[test]
fn s3_the_remedy_for_a_failed_stage_does_not_promise_an_undo_that_does_not_exist() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    h.with(|w| w.node_setup_tool_fails = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert!(
        run.out
            .contains("never changes a daemon that is enabled or running, or one it did not make"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("node-daemon undo"), "{}", run.out);
}

/// The flow parses lines the script prints, and the fake prints them from a
/// reading of the script. This test reads the script and requires every word
/// the parser and the fake depend on to be there verbatim, so that a change to
/// one cannot pass unnoticed by the other. It reads the script's text and runs
/// nothing.
#[test]
fn the_words_the_flow_parses_are_the_words_the_script_prints() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/host/stratum-host.sh");
    let script = fs::read_to_string(&path).unwrap();
    for needle in [
        // The verdict lines: `PASS  node-daemon <item>: ...` and `FAIL  ...`.
        "'PASS  node-daemon %s: %s\\n'",
        "'FAIL  node-daemon %s: %s\\n'",
        "nd_pass linger",
        "nd_pass cgroups",
        "nd_pass files",
        "nd_pass daemon",
        // The dry-run line that makes the flow ask for the typed name.
        "run loginctl enable-linger \"$NODE_USER\"",
        "detail \"would run: $*\"",
        // The two outcomes for a daemon that is already there.
        "already present, nothing changed",
        "REFUSED. The daemon above does not pass the checks",
        "never reinstalls, reconfigures or restarts a daemon",
        // The digest refusal and the load's own words.
        "nothing was loaded: SHA-256 of $ND_FILE does not match the one given",
        "already present: $base added no image and moved no tag",
        "tag MOVED",
        "tags outside the profile's images were added or moved",
        "images may already be loaded",
        "--expect-image",
        "--image-sha256",
        "cannot be reached (systemctl --user show-environment fails)",
        "ExecStart=$NH/bin/dockerd-rootless.sh",
        // The dispatch word the wrapper passes.
        "node-daemon",
    ] {
        assert!(
            script.contains(needle),
            "the script no longer holds {needle:?}"
        );
    }
    let wrapper = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/host/stratum-instance"),
    )
    .unwrap();
    assert!(
        wrapper.contains(
            "check|prepare|add-slots|remove-slots|member-dirs|host-addresses|undo|node-daemon"
        ),
        "the wrapper's host passthrough list lost node-daemon"
    );
}

#[test]
fn gd13_on_a_fresh_host_a_run_killed_anywhere_and_resumed_ends_where_an_uninterrupted_run_does() {
    // The same as the flow test of that name, on a host where S3 changes things: the
    // account, lingering and the daemon. The fake's setup tool is atomic; a real one
    // killed inside it leaves a unit this command finishes on the rerun (shell test
    // `our_own_unfinished_install_is_finished_by_running_the_tool_again_and_not_refused`).
    let reference = tempfile::tempdir().unwrap();
    let h = fresh(reference.path());
    run_agreeing(&h, reference.path(), &options())
        .result
        .unwrap();
    let expected = h.summary();
    let total = h.log().len();
    assert!(expected.contains("node_daemon=true/true"), "{expected}");
    for kill in 0..total {
        let tmp = tempfile::tempdir().unwrap();
        let h = fresh(tmp.path());
        h.with(|w| w.kill_at = Some(kill));
        let first = run_agreeing(&h, tmp.path(), &options());
        assert!(
            first.result.is_err(),
            "killed at command {kill} must stop the run"
        );
        h.with(|w| w.kill_at = None);
        run_agreeing(&h, tmp.path(), &options())
            .result
            .unwrap_or_else(|e| panic!("resume after kill at {kill}: {e}"));
        assert_eq!(h.summary(), expected, "killed at command {kill}");
    }
}

#[test]
fn gd15_on_a_fresh_host_a_dry_run_shows_the_node_daemon_commands_and_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = fresh(tmp.path());
    let mut opts = options();
    opts.dry_run = true;
    let before = h.summary();
    let run = run_agreeing(&h, tmp.path(), &opts);
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert_eq!(h.summary(), before);
    assert_eq!(h.mutations(), Vec::new());
    assert!(!common::state_path(tmp.path()).exists());
    assert!(run.out.contains("host node-daemon prepare"), "{}", run.out);
}
