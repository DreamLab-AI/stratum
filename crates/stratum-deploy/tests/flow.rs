//! The runner: GD10 to GD15, GD25 to GD29. Everything runs against the fake
//! host; nothing here has run on a real one.

mod common;

use std::fs;

use common::{host, options, recipient, run_agreeing, run_with, run_with_yes, state_path, DID};
use stratum_deploy::exec::{Executor as _, ALLOWED_PROGRAMS};
use stratum_deploy::testing::ScriptedPrompter;

fn names(host: &stratum_deploy::testing::FakeHost) -> Vec<String> {
    host.log()
        .iter()
        .map(|c| c.program_name().to_owned())
        .collect()
}

#[test]
fn gd10_refuses_without_root_and_names_why() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.euid = 1000);
    let run = run_agreeing(&h, tmp.path(), &options());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("must run as root") && err.message().contains("creates accounts"),
        "{}",
        err.message()
    );
    assert_eq!(h.log().len(), 0, "no command ran");
}

#[test]
fn gd10_refuses_inside_a_container() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.container = true);
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert!(
        err.message().contains("inside a container"),
        "{}",
        err.message()
    );
    assert!(h.log().is_empty() && !state_path(tmp.path()).exists());
}

#[test]
fn gd11_every_command_is_printed_before_the_question_that_lets_it_run() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap();
    let stage = |from: &str, to: &str| {
        let start = run.out.find(from).expect(from);
        let end = run.out[start..]
            .find(to)
            .map_or(run.out.len(), |e| start + e);
        run.out[start..end].to_owned()
    };
    let accounts = stage("S2 accounts", "Downloads:");
    let shown = accounts
        .find("useradd -r -U -m -s /usr/sbin/nologin stratum-node")
        .expect("useradd is shown");
    assert!(
        accounts[shown..].contains("Run these commands?"),
        "the question follows the command"
    );
    let prepare = stage("S4 host preparation", "Every stage built");
    let shown = prepare
        .find("host prepare --rootless-extras")
        .expect("prepare is shown");
    assert!(prepare[shown..].contains("Run these commands?"));
    assert!(run.out.contains("what and why:"));
}

#[test]
fn gd11_with_no_terminal_and_no_yes_it_stops_before_the_first_change() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_with(&h, tmp.path(), &options(), ScriptedPrompter::none());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert_eq!(h.mutations().len(), 0, "no command ran");
    assert!(!state_path(tmp.path()).exists());
}

#[test]
fn gd11_yes_does_not_answer_a_typed_confirmation_without_a_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert!(
        err.message().contains("type `stratum-node`"),
        "{}",
        err.message()
    );
    assert!(
        h.mutations().is_empty(),
        "no account may be created without the typed name"
    );
}

#[test]
fn gd25_a_wrong_typed_name_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&["yes", "yes", "yes", "yes", "yes", "stratum-nod"]),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3);
    assert_eq!(h.mutations().len(), 0, "no command ran");
}

#[test]
fn gd25_the_tenant_name_is_typed_before_prepare_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    // Inputs: yes (run), yes, yes (key, recipient). Accounts: yes, name. Downloads: nothing to do.
    // Host preparation: yes (run), then a wrong tenant name.
    let answers = ["yes", "yes", "yes", "yes", "stratum-node", "yes", "wrong"];
    let run = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&answers),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3, "{}", run.out);
    assert!(
        h.mutations().iter().all(|c| c.program_name() == "useradd"),
        "{:?}",
        names(&h)
    );
    assert!(
        !h.log()
            .iter()
            .any(|c| c.mutates && c.args.iter().any(|a| a == "prepare")),
        "`prepare` itself did not run before the name was typed (its read-only dry run did, to say what it would change)"
    );
    assert!(!h.0.borrow().prepared);
}

#[test]
fn gd25_an_account_is_created_with_no_login_and_only_that_command() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let adds: Vec<_> = h
        .log()
        .into_iter()
        .filter(|c| c.program_name() == "useradd")
        .collect();
    assert_eq!(
        adds.len(),
        1,
        "only the node account; the tenant account is made by prepare"
    );
    assert_eq!(
        adds[0].args,
        ["-r", "-U", "-m", "-s", "/usr/sbin/nologin", "stratum-node"]
    );
    assert!(
        !names(&h)
            .iter()
            .any(|n| matches!(n.as_str(), "usermod" | "userdel" | "passwd" | "chsh")),
        "the flow never modifies or deletes an account"
    );
}

#[test]
fn gd26_no_command_reaches_a_firewall_a_tunnel_or_a_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    for c in h.log() {
        assert!(
            ALLOWED_PROGRAMS.contains(&c.program_name()),
            "{}",
            c.display()
        );
        for word in [
            "nft",
            "ufw",
            "firewall-cmd",
            "iptables",
            "cloudflared",
            "caddy",
            "nginx",
            "ssh",
        ] {
            assert!(
                !c.display().split_whitespace().any(|w| w == word),
                "{word} in {}",
                c.display()
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn gd26_the_real_executor_never_starts_a_firewall_tool_even_with_one_on_its_path() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let calls = tmp.path().join("calls");
    let stub = |dir: &std::path::Path, name: &str, body: &str| {
        let p = dir.join(name);
        fs::write(
            &p,
            format!(
                "#!/bin/sh\necho \"{name} $*\" >> {}\n{body}\n",
                calls.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    };
    for tool in ["nft", "ufw", "firewall-cmd", "cloudflared", "iptables"] {
        stub(&bin, tool, "exit 0");
    }
    stub(&bin, "useradd", "exit 0");
    let release = tmp.path().join("release/deploy/host");
    fs::create_dir_all(&release).unwrap();
    let mark = tmp.path().join("prepared");
    stub(
        &release,
        "stratum-instance",
        &format!("case \"$*\" in\n *\"host prepare\"*\"--dry-run\"*) exit 0;;\n *\"host prepare\"*) : > {m}; exit 0;;\n *\"host check\"*) if [ -f {m} ]; then echo 'PASS  item 0 a: b'; echo 'PASS  item 1 a: b'; echo 'PASS  item 2 a: b'; echo 'PASS  item 3 a: b'; echo 'PASS  item 4 a: b'; echo 'PASS  item 5 a: b'; echo 'PASS  item 6 a: b'; echo 'FAIL  item 7 a: b'; exit 1; fi; echo 'FAIL  item 2 a: b'; exit 1;;\nesac\nexit 0", m = mark.display()),
    );
    let h = host(tmp.path());
    let opts = options();
    let inst = stratum_deploy::instance::Instance::load(&h, &opts.instance_dir, "forum").unwrap();
    let store = stratum_deploy::state::Store::new(&inst.state_dir, common::me());
    let mut exec = stratum_deploy::exec::RealExecutor::new(&bin.to_string_lossy());
    let mut out = Vec::new();
    let mut prompter = ScriptedPrompter::agreeing();
    let result = {
        let mut ui = stratum_deploy::ui::Ui::new(&mut out, &mut prompter);
        stratum_deploy::runner::run(&h, &mut exec, &mut ui, &store, &opts, &inst)
    };
    result.unwrap_or_else(|e| panic!("{e}\n{}", String::from_utf8_lossy(&out)));
    let log = fs::read_to_string(&calls).unwrap();
    for tool in ["nft", "ufw", "firewall-cmd", "cloudflared", "iptables"] {
        assert!(
            !log.lines().any(|l| l.starts_with(&format!("{tool} "))),
            "{tool} was called:\n{log}"
        );
    }
    assert!(
        log.contains("useradd -r -U -m -s /usr/sbin/nologin stratum-node")
            && log.contains("host prepare"),
        "{log}"
    );
    // And a direct request to start one is refused before it spawns.
    for tool in ["nft", "ufw", "firewall-cmd", "cloudflared"] {
        assert!(exec
            .run(&stratum_deploy::exec::Command::changing(tool, &["x"]))
            .is_err());
    }
    assert!(!fs::read_to_string(&calls)
        .unwrap()
        .lines()
        .any(|l| l.starts_with("nft ")));
}

#[test]
fn gd27_nothing_offers_or_sets_an_egress_lan_or_actuation_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap();
    let everything = format!(
        "{}\n{}",
        run.out,
        h.log()
            .iter()
            .map(stratum_deploy::exec::Command::display)
            .collect::<Vec<_>>()
            .join("\n")
    )
    .to_lowercase();
    for word in [
        "egress",
        "actuation",
        "federation",
        "lan_class",
        "lan class",
    ] {
        assert!(!everything.contains(word), "{word} appears");
    }
    assert!(h
        .log()
        .iter()
        .all(|c| c.args.iter().all(|a| !a.contains("egress"))
            && c.env.iter().all(|(k, _)| k == "STRATUM_INSTANCE_DIR")));
}

#[test]
fn gd12_a_second_run_repeats_nothing_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let after_first = h.mutations().len();
    let second = run_agreeing(&h, tmp.path(), &options());
    second.result.unwrap();
    assert_eq!(
        h.mutations().len(),
        after_first,
        "a second run changes nothing"
    );
    assert!(
        second.out.matches("already done").count() >= 4,
        "{}",
        second.out
    );
}

#[test]
fn gd12_the_state_file_is_private_and_holds_only_stage_outcomes_and_public_values() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let path = state_path(tmp.path());
    let mode = std::os::unix::fs::MetadataExt::mode(&fs::metadata(&path).unwrap()) & 0o777;
    assert_eq!(mode, 0o600);
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("stage accounts done 1000")
            && text.contains(&format!("input operator_did {DID}"))
            && text.contains(&recipient())
    );
    assert!(text.lines().all(|l| l.starts_with("stage ")
        || l.starts_with("input ")
        || l.starts_with("stratum-deploy-state")));
}

#[test]
fn gd12_a_recorded_stage_whose_check_now_fails_is_drift_and_is_not_redone_without_a_question() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let before = h.mutations().len();
    h.with(|w| {
        w.accounts.remove("stratum-node");
    });
    // --yes with no terminal cannot answer the drift question.
    let no_one = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    assert!(
        no_one
            .out
            .contains("DRIFT: recorded as done, but now: account stratum-node does not exist"),
        "{}",
        no_one.out
    );
    assert_eq!(no_one.result.unwrap_err().exit_code(), 3);
    assert_eq!(h.mutations().len(), before);
    // A person who says no leaves it alone.
    let refuses = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&["no"]),
    );
    assert!(refuses.result.is_err());
    assert_eq!(h.mutations().len(), before);
    // A person who says yes redoes it.
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    assert_eq!(
        h.log()
            .iter()
            .filter(|c| c.program_name() == "useradd")
            .count(),
        2,
        "the account is made again"
    );
}

#[test]
fn gd13_a_run_killed_anywhere_and_resumed_ends_where_an_uninterrupted_run_does() {
    let reference = tempfile::tempdir().unwrap();
    let h = host(reference.path());
    run_agreeing(&h, reference.path(), &options())
        .result
        .unwrap();
    let expected = h.summary();
    let total = h.log().len();
    assert!(total >= 5, "the run has enough commands to cut: {total}");
    for kill in 0..total {
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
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
fn gd14_a_failed_stage_stops_with_the_output_the_remedy_and_the_undo_command() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.fail_mutation = Some(1));
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("FAILED:") && run.out.contains("boom: the command failed"),
        "{}",
        run.out
    );
    assert!(
        run.out.contains("Remedy:") && run.out.contains("host undo --dry-run"),
        "{}",
        run.out
    );
    assert!(
        run.out.contains("userdel -r stratum-node") && run.out.contains("never deletes an account")
    );
    assert!(
        !run.out.contains('\u{1b}') && run.out.contains("\\u{1b}"),
        "command output is escaped"
    );
    let last = h.log().pop().unwrap();
    assert!(
        last.mutates && last.args.contains(&"prepare".to_owned()),
        "nothing runs after the failing command: {}",
        last.display()
    );
    let state = fs::read_to_string(state_path(tmp.path())).unwrap();
    assert!(state.contains("stage host_prepare failed") && state.contains("stage accounts done"));
}

#[test]
fn gd15_a_dry_run_shows_every_command_and_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.dry_run = true;
    let run = run_with(&h, tmp.path(), &opts, ScriptedPrompter::none());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.mutations().is_empty(), "{:?}", h.mutations());
    assert!(!state_path(tmp.path()).exists() && !tmp.path().join("state").exists());
    for shown in [
        "useradd -r -U -m -s /usr/sbin/nologin stratum-node",
        "host prepare --rootless-extras /srv/in/docker-rootless-extras-29.9.2.tgz",
        "host prepare --rootless-extras",
        "--dry-run",
    ] {
        assert!(run.out.contains(shown), "{shown}\n{}", run.out);
    }
    assert!(run.out.contains("DRY RUN") && run.out.contains("Not built yet"));
}

#[test]
fn gd16_preflight_alone_writes_nothing_and_runs_no_command() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.preflight_only = true;
    run_with(&h, tmp.path(), &opts, ScriptedPrompter::none())
        .result
        .unwrap();
    assert!(h.log().is_empty() && !tmp.path().join("state").exists());
}

#[test]
fn gd16_a_failing_preflight_prints_what_why_and_remedy_and_runs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.cgroup_v2 = false);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("FAIL cgroup:")
            && run.out.contains("why:")
            && run
                .out
                .contains("remedy: add systemd.unified_cgroup_hierarchy=1"),
        "{}",
        run.out
    );
    assert!(h.log().is_empty() && !tmp.path().join("state").exists());
}

#[test]
fn gd28_nothing_is_downloaded_until_the_url_and_digest_are_shown_and_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    // Inputs need yes, yes, yes; accounts yes and the name; the download stage: run, then no.
    let answers = ["yes", "yes", "yes", "yes", "stratum-node", "yes", "no"];
    let run = run_with(&h, tmp.path(), &opts, ScriptedPrompter::terminal(&answers));
    assert_eq!(run.result.unwrap_err().exit_code(), 3, "{}", run.out);
    assert!(
        run.out
            .contains("Download https://download.example/slirp4netns")
            && run.out.contains(&"bb".repeat(32))
    );
    assert!(
        !names(&h).contains(&"curl".to_owned()),
        "declined: nothing fetched"
    );
}

#[test]
fn gd28_a_confirmed_download_with_the_right_digest_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.downloads.insert(
            "https://download.example/slirp4netns".into(),
            "bb".repeat(32),
        );
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    run_agreeing(&h, tmp.path(), &opts).result.unwrap();
    assert!(h
        .0
        .borrow()
        .files
        .contains_key(std::path::Path::new("/srv/in/slirp4netns")));
    let curl = h
        .log()
        .into_iter()
        .find(|c| c.program_name() == "curl")
        .unwrap();
    assert!(
        curl.args.windows(2).any(|w| w == ["--proto", "=https"])
            && curl.args.last().unwrap() == "https://download.example/slirp4netns"
    );
}

#[test]
fn gd28_a_digest_mismatch_stops_the_stage_and_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.downloads.insert(
            "https://download.example/slirp4netns".into(),
            "cc".repeat(32),
        );
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let run = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("nothing was kept"), "{}", run.out);
    assert!(
        h.0.borrow()
            .files
            .keys()
            .all(|p| !p.to_string_lossy().contains("slirp4netns")),
        "neither the file nor its .part remains"
    );
    assert!(!h.log().iter().any(|c| c.program_name() == "mv"));
    assert!(
        !h.log()
            .iter()
            .any(|c| c.args.iter().any(|a| a == "prepare")),
        "no later stage ran"
    );
}

#[test]
fn gd28_a_dry_run_downloads_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    opts.dry_run = true;
    let run = run_with(&h, tmp.path(), &opts, ScriptedPrompter::none());
    run.result.unwrap();
    assert!(run.out.contains("curl") && h.mutations().is_empty());
}

#[test]
fn gd29_a_secret_key_given_as_an_option_is_refused_and_never_echoed() {
    for secret in [
        "nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq",
        "AGE-SECRET-KEY-PQ-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
        let mut opts = options();
        if secret.starts_with("nsec") {
            opts.operator = Some(secret.into());
        } else {
            opts.age_recipient = Some(secret.into());
        }
        let run = run_agreeing(&h, tmp.path(), &opts);
        let err = run.result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(!run.out.contains(secret) && !err.message().contains(secret));
        assert!(h.log().is_empty() && !state_path(tmp.path()).exists());
    }
}

#[test]
fn gd29_a_secret_key_typed_at_the_prompt_is_refused_and_never_echoed() {
    let secret = "NSEC1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQ";
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.operator = None;
    let run = run_with(
        &h,
        tmp.path(),
        &opts,
        ScriptedPrompter::terminal(&["yes", secret]),
    );
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        !run.out.contains(secret)
            && !err.message().contains(secret)
            && !run.out.to_lowercase().contains("nsec1qqq")
    );
    assert_eq!(h.mutations().len(), 0, "no command ran");
}

#[test]
fn gd29_the_public_key_is_shown_back_in_both_forms_for_confirmation_and_the_seat_warning_comes_first(
) {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.operator = None;
    opts.age_recipient = None;
    let answers = [
        "yes",
        DID,
        "yes",
        &recipient(),
        "yes",
        "yes",
        "stratum-node",
        "yes",
        "stratum-jobs",
    ];
    let run = run_with(&h, tmp.path(), &opts, ScriptedPrompter::terminal(&answers));
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    let warn = run.out.find("cannot be moved to another key").unwrap();
    let ask = run.out.find("Your public key").unwrap();
    assert!(
        warn < ask,
        "the seat warning comes before the key is asked for"
    );
    assert!(
        run.out.contains(&format!("Operator DID:  {DID}"))
            && run.out.contains("Operator npub: npub1")
    );
    assert!(!run.out.contains("secret key is needed"));
}

fn exposed_node_account(host: &stratum_deploy::testing::FakeHost) {
    host.with(|w| {
        let mut a = stratum_deploy::testing::clean_account(900);
        a.shell = "/bin/bash".into();
        a.has_authorized_keys = true;
        w.accounts.insert("stratum-node".into(), a);
    });
}

#[test]
fn gd19_an_existing_account_is_never_changed_and_its_exposure_must_be_acknowledged_by_typing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    exposed_node_account(&h);
    let before = h.0.borrow().accounts.clone();
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap();
    assert!(
        run.out.contains("WARNING account-shell")
            && run.out.contains("WARNING account-authorized-keys"),
        "{}",
        run.out
    );
    assert!(
        run.out.contains("can claim the node until the claim stage")
            && run.out.contains("acknowledge stratum-node")
    );
    assert!(
        h.log()
            .iter()
            .all(|c| c.program_name() != "useradd"
                || c.args.last().is_some_and(|a| a != "stratum-node")),
        "the existing account is not touched"
    );
    assert_eq!(
        h.0.borrow().accounts["stratum-node"],
        before["stratum-node"]
    );
    let state = fs::read_to_string(state_path(tmp.path())).unwrap();
    assert!(
        state.contains("input ack_node_account account-shell,account-authorized-keys"),
        "{state}"
    );
    // A second run does not ask again while the exposure is the same.
    let again = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    again.result.unwrap();
}

#[test]
fn gd19_a_wrong_acknowledgement_stops_the_flow_and_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    exposed_node_account(&h);
    let answers = ["yes", "yes", "yes", "yes", "i understand"];
    let run = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&answers),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3);
    assert_eq!(h.mutations().len(), 0, "no command ran");
    assert!(!fs::read_to_string(state_path(tmp.path()))
        .unwrap_or_default()
        .contains("ack_node_account"));
}

#[test]
fn gd19_a_changed_exposure_asks_again() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    exposed_node_account(&h);
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    h.with(|w| w.accounts.get_mut("stratum-node").unwrap().group_members = vec!["alice".into()]);
    let run = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    assert!(
        run.out.contains("DRIFT") && run.out.contains("not acknowledged"),
        "{}",
        run.out
    );
}

#[test]
fn gd12_host_preparation_is_done_when_the_items_prepare_owns_pass_whatever_item_7_says() {
    // `host check` exits 1 here because item 7 (workspace slots, which only
    // `add-slots` makes) fails; items 0 to 6 pass.
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let second = run_agreeing(&h, tmp.path(), &options());
    second.result.unwrap();
    let stage = &second.out[second.out.find("S4 host preparation").unwrap()..];
    assert!(stage.contains("already done"), "{}", second.out);
    assert_eq!(
        h.mutations()
            .iter()
            .filter(|c| c.args.contains(&"prepare".to_owned()))
            .count(),
        1
    );
}

#[test]
fn gd14_an_owned_item_that_still_fails_after_prepare_fails_the_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.broken_item = Some(4));
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("FAIL  item 4") && run.out.contains("FAILED:"),
        "{}",
        run.out
    );
    assert!(fs::read_to_string(state_path(tmp.path()))
        .unwrap()
        .contains("stage host_prepare failed"));
}

#[test]
fn gd25_an_existing_tenant_account_that_prepare_would_change_needs_the_typed_name_too() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.accounts.insert(
            "stratum-jobs".into(),
            stratum_deploy::testing::clean_account(950),
        );
        w.subids_missing = true;
    });
    let answers = ["yes", "yes", "yes", "yes", "stratum-node", "yes", "no"];
    let run = run_with(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&answers),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3, "{}", run.out);
    assert!(
        run.out.contains("would run: usermod --add-subuids")
            && run
                .out
                .contains("create or change the tenant daemon account"),
        "{}",
        run.out
    );
    assert!(
        !h.log()
            .iter()
            .any(|c| c.mutates && c.args.contains(&"prepare".to_owned())),
        "prepare did not run without the typed name"
    );
    // With the name typed, it goes on.
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    assert!(h.0.borrow().prepared);
}

#[test]
fn gd25_no_typed_name_is_asked_when_prepare_would_change_no_account() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.accounts.insert(
            "stratum-node".into(),
            stratum_deploy::testing::clean_account(900),
        );
        w.accounts.insert(
            "stratum-jobs".into(),
            stratum_deploy::testing::clean_account(950),
        );
    });
    // No terminal at all: only plain questions remain, and `--yes` answers them.
    let run = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.0.borrow().prepared);
}

#[test]
fn gd28_a_download_into_a_directory_others_can_write_is_refused_before_anything_is_fetched() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.unsafe_dirs.push("/srv/in".into());
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let run = run_agreeing(&h, tmp.path(), &opts);
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("closed to group and others"),
        "{}",
        err.message()
    );
    assert!(!names(&h).contains(&"curl".to_owned()));
}

#[test]
fn gd11_instance_files_the_wrapper_refuses_stop_the_flow_before_anything_changes() {
    for yes in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
        h.with(|w| w.instance_check_fails = true);
        let run = if yes {
            run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none())
        } else {
            run_agreeing(&h, tmp.path(), &options())
        };
        let err = run.result.unwrap_err();
        assert_eq!(err.exit_code(), 1, "yes={yes}");
        assert!(
            err.message().contains("also used by other.env")
                && err.message().contains("Fix the instance file"),
            "{}",
            err.message()
        );
        assert_eq!(
            h.mutations().len(),
            0,
            "yes={yes}: no account may be made for files the wrapper refuses"
        );
        assert!(!state_path(tmp.path()).exists(), "yes={yes}");
    }
}
