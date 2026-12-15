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
        .find("useradd -U -m -s /usr/sbin/nologin stratum-node")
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
    // A first run is killed at its first change, after the inputs were recorded.
    h.with(|w| w.kill_at = Some(1));
    run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    h.with(|w| w.kill_at = None);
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
        ["-U", "-m", "-s", "/usr/sbin/nologin", "stratum-node"]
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
            ALLOWED_PROGRAMS.contains(&c.program_name()) || c.program_name() == "stratum-instance",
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

/// Runs each command on the real executor and, when it is `useradd`, also on
/// the fake world, so the facts the flow reads back see the account the stub
/// stood for.
struct RealThenFake {
    real: stratum_deploy::exec::RealExecutor,
    fake: stratum_deploy::testing::FakeHost,
}

impl stratum_deploy::exec::Executor for RealThenFake {
    fn run(
        &mut self,
        cmd: &stratum_deploy::exec::Command,
    ) -> std::io::Result<stratum_deploy::exec::Outcome> {
        let out = self.real.run(cmd)?;
        if cmd.program_name() == "useradd" {
            self.fake.run(cmd)?;
        }
        Ok(out)
    }
}

#[cfg(unix)]
#[test]
fn gd26_the_real_executor_never_starts_a_firewall_tool_even_with_one_on_its_path() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = common::one_flow_at_a_time();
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
        &format!("case \"$*\" in\n *\"host node-daemon prepare\"*\"--dry-run\"*) exit 0;;\n *\"host node-daemon prepare\"*) : > {nd}; exit 0;;\n *\"host node-daemon check\"*) if [ -f {nd} ]; then for i in linger cgroups files daemon; do echo \"PASS  node-daemon $i: ok\"; done; exit 0; fi; echo 'FAIL  node-daemon linger: lingering is off'; exit 1;;\n *\"host prepare\"*\"--dry-run\"*) exit 0;;\n *\"host prepare\"*) : > {m}; exit 0;;\n *\"host check\"*) if [ -f {m} ]; then echo 'PASS  item 0 a: b'; echo 'PASS  item 1 a: b'; echo 'PASS  item 2 a: b'; echo 'PASS  item 3 a: b'; echo 'PASS  item 4 a: b'; echo 'PASS  item 5 a: b'; echo 'PASS  item 6 a: b'; echo 'FAIL  item 7 a: b'; exit 1; fi; echo 'FAIL  item 2 a: b'; exit 1;;\n*\"node config --images\"*) printf 'stratum-node:1\\nstratum-signer:1\\nstratum-gate:1\\nstratum-pod-proxy:1\\nstratum-pod:1\\n'; exit 0;;\n *\"tenant config --images\"*) echo 'stratum-runner:1'; exit 0;;\nesac\nexit 0", m = mark.display(), nd = tmp.path().join("node-daemon").display()),
    );
    let h = host(tmp.path());
    let opts = options();
    let inst = stratum_deploy::instance::Instance::load(&h, &opts.instance_dir, "forum").unwrap();
    let store = stratum_deploy::state::Store::new(&inst.state_dir, common::me());
    let checked = stratum_deploy::runner::verify_release(&h, &inst).unwrap();
    let real =
        stratum_deploy::exec::RealExecutor::new(&bin.to_string_lossy()).trusting_script(&checked);
    let mut exec = RealThenFake {
        real,
        fake: h.clone(),
    };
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
        log.contains("useradd -U -m -s /usr/sbin/nologin stratum-node")
            && log.contains("host node-daemon prepare")
            && log.contains("host prepare")
            && log.contains("forum node build")
            && log.contains("forum tenant build"),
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
    // The one stage that cannot be checked read-only is the image build: a
    // second run offers it again, and it is a cached rebuild. Nothing else
    // is repeated.
    let repeated: Vec<String> = h.mutations()[after_first..]
        .iter()
        .map(|c| c.args[1..3].join(" "))
        .collect();
    assert_eq!(
        repeated,
        ["node build", "tenant build"],
        "a second run repeats only the cached image build"
    );
    assert!(
        second.out.matches("already done").count() >= 4,
        "{}",
        second.out
    );
    assert!(
        second.out.contains("cannot be checked") && !second.out.contains("DRIFT"),
        "the image stage says it cannot be checked and does not claim drift: {}",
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
        "useradd -U -m -s /usr/sbin/nologin stratum-node",
        "host prepare --rootless-extras /srv/in/docker-rootless-extras-29.9.2.tgz",
        "host prepare --rootless-extras",
        "--dry-run",
    ] {
        assert!(run.out.contains(shown), "{shown}\n{}", run.out);
    }
    assert!(run.out.contains("DRY RUN") && run.out.contains("Not built yet"));
}

#[test]
fn gd16_preflight_alone_writes_nothing_and_runs_only_the_read_only_instance_check() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let mut opts = options();
    opts.preflight_only = true;
    run_with(&h, tmp.path(), &opts, ScriptedPrompter::none())
        .result
        .unwrap();
    // The one command is the read-only validation of the instance files.
    let log = h.log();
    assert!(
        log.len() == 1 && log[0].args == ["check"] && !log[0].mutates,
        "{log:?}"
    );
    assert!(!tmp.path().join("state").exists());
}

#[test]
fn gd16_a_failing_preflight_prints_what_why_and_remedy_and_changes_nothing() {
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
    assert!(h.mutations().is_empty() && !tmp.path().join("state").exists());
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
        "yes",
        "yes",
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
    // A person answers the two public-key questions, which `--yes` never answers.
    // A third question would find no answer and stop the run: none is asked.
    let run = run_with_yes(
        &h,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&["yes", "yes"]),
    );
    run.result.unwrap_or_else(|e| panic!("{e}\n{}", run.out));
    assert!(h.0.borrow().prepared);
}

#[test]
fn gd28_a_download_into_a_directory_others_can_write_is_refused_before_anything_is_fetched() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.untrusted.insert(
            "/srv/in".into(),
            "can be written by its group or by others".into(),
        );
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let run = run_agreeing(&h, tmp.path(), &opts);
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message()
            .contains("can be written by its group or by others"),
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
            err.message().contains("Fix the instance file")
                && run.out.contains("also used by other.env"),
            "{}\n{}",
            err.message(),
            run.out
        );
        assert_eq!(
            h.mutations().len(),
            0,
            "yes={yes}: no account may be made for files the wrapper refuses"
        );
        assert!(!state_path(tmp.path()).exists(), "yes={yes}");
    }
}

// ---- Review fixes for PR 126: B1 (paths root trusts), B2 (subordinate ranges) ----

fn untrusted(h: &stratum_deploy::testing::FakeHost, path: &str, why: &str) {
    h.with(|w| {
        w.untrusted.insert(path.into(), why.into());
    });
}

#[test]
fn b1_an_instance_file_root_cannot_trust_is_refused_before_it_is_read() {
    for (path, why) in [
        (
            "/etc/stratum/instances/forum.env",
            "is owned by user 1000, not by root",
        ),
        (
            "/etc/stratum/instances",
            "can be written by its group or by others",
        ),
        ("/etc/stratum/instances/forum.env", "is a symbolic link"),
        ("/etc/stratum", "is a symbolic link"),
    ] {
        let h = stratum_deploy::testing::FakeHost::healthy();
        untrusted(&h, path, why);
        let err = stratum_deploy::instance::Instance::load(
            &h,
            std::path::Path::new("/etc/stratum/instances"),
            "forum",
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2, "{path}");
        assert!(
            err.message().contains(why)
                && err.message().contains("chown root:root")
                && err.message().contains("Nothing was read or run"),
            "{}",
            err.message()
        );
    }
}

#[test]
fn b1_a_release_tree_root_cannot_trust_is_refused_before_any_command() {
    for (suffix, why) in [
        ("release", "is owned by user 1000, not by root"),
        ("release/deploy", "can be written by its group or by others"),
        ("release/deploy/host/stratum-instance", "is a symbolic link"),
        ("release/deploy/host", "is a symbolic link"),
        (
            "release/deploy/host/stratum-host.sh",
            "is owned by user 1000, not by root",
        ),
    ] {
        for mode in ["plain", "yes", "dry-run", "preflight-only"] {
            let tmp = tempfile::tempdir().unwrap();
            let h = host(tmp.path());
            untrusted(&h, &tmp.path().join(suffix).to_string_lossy(), why);
            let mut opts = options();
            opts.dry_run = mode == "dry-run";
            opts.preflight_only = mode == "preflight-only";
            let run = if mode == "yes" {
                run_with_yes(&h, tmp.path(), &opts, ScriptedPrompter::none())
            } else {
                run_agreeing(&h, tmp.path(), &opts)
            };
            let err = run.result.unwrap_err();
            assert_eq!(err.exit_code(), 2, "{suffix} {mode}");
            assert!(
                err.message().contains(why)
                    && err.message().contains("sudo cp -a")
                    && err.message().contains("quick start"),
                "{}",
                err.message()
            );
            assert!(
                h.log().is_empty(),
                "{suffix} {mode}: a command ran: {:?}",
                h.log()
            );
            assert!(!tmp.path().join("state").exists());
        }
    }
}

#[test]
fn b1_a_user_writable_ancestor_of_the_release_is_refused_too() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    untrusted(
        &h,
        &tmp.path().to_string_lossy(),
        "can be written by its group or by others",
    );
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert_eq!(h.log(), Vec::new());
}

#[test]
fn b1_the_instance_file_may_not_set_a_key_twice() {
    let h = stratum_deploy::testing::FakeHost::healthy();
    h.with(|w| {
        let text = format!(
            "{}STRATUM_NODE_PORT=9999\n",
            stratum_deploy::testing::instance_text()
        );
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    let err = stratum_deploy::instance::Instance::load(
        &h,
        std::path::Path::new("/etc/stratum/instances"),
        "forum",
    )
    .unwrap_err();
    assert!(
        err.message().contains("STRATUM_NODE_PORT twice"),
        "{}",
        err.message()
    );
}

#[test]
fn b1_the_check_of_the_instance_files_runs_before_preflight_prints_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.instance_check_fails = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(!run.out.contains("S0 preflight"), "{}", run.out);
}

#[test]
fn n12_text_from_a_script_never_starts_a_line_at_the_left_margin() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.instance_check_fails = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap_err();
    let line = run
        .out
        .lines()
        .find(|l| l.contains("also used by other.env"))
        .expect("the script's output is shown");
    assert!(line.starts_with("    | "), "{line:?}");
}

#[test]
fn b2_the_node_account_is_made_as_an_ordinary_account_so_it_gets_subordinate_ranges() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let add = h
        .log()
        .into_iter()
        .find(|c| c.program_name() == "useradd")
        .unwrap();
    assert!(!add.args.contains(&"-r".to_owned()), "{}", add.display());
    // And the fresh host gets all the way through prepare, because prepare's item 3 is met.
    assert!(h.0.borrow().prepared);
}

#[test]
fn b2_an_account_that_useradd_leaves_without_ranges_stops_the_stage_with_commands_and_no_usermod() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.useradd_gives_no_subids = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("created without subordinate ID ranges")
            && run.out.contains("usermod --add-subuids <START>")
            && run.out.contains("userdel -r stratum-node"),
        "{}",
        run.out
    );
    assert!(!names(&h).contains(&"usermod".to_owned()));
    assert!(
        !h.log()
            .iter()
            .any(|c| c.args.iter().any(|a| a == "prepare")),
        "prepare was not reached"
    );
    let state = fs::read_to_string(state_path(tmp.path())).unwrap();
    assert!(
        state.contains("input created_node_account stratum-node"),
        "{state}"
    );
    // A second run is refused by preflight with the same remedy, before any command changes anything.
    let before = h.mutations().len();
    let again = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(again.result.unwrap_err().exit_code(), 1);
    assert!(again.out.contains("FAIL account-subids"), "{}", again.out);
    assert_eq!(h.mutations().len(), before);
}

#[test]
fn b2_a_missing_tenant_home_fails_preflight_and_the_flow_invents_none() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        let text = stratum_deploy::testing::instance_text_in(
            &tmp.path().join("state").to_string_lossy(),
            &tmp.path().join("release").to_string_lossy(),
        )
        .replace("STRATUM_TENANT_HOME=/home/stratum-jobs\n", "");
        w.texts
            .insert("/etc/stratum/instances/forum.env".into(), text);
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    // Preflight says so, with the key to add, before anything changes.
    assert!(
        run.out.contains("FAIL tenant-home-unset") && run.out.contains("STRATUM_TENANT_HOME="),
        "{}",
        run.out
    );
    assert_eq!(h.mutations(), Vec::new());
    assert!(
        h.log()
            .iter()
            .all(|c| !c.display().contains("/var/lib/stratum-jobs")),
        "no tenant home was made up"
    );
}

#[test]
fn b2_the_fake_prepare_stops_at_item_3_when_the_node_account_has_no_range() {
    use stratum_deploy::exec::{Command, Executor as _};
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.accounts.insert(
            "stratum-node".into(),
            stratum_deploy::testing::clean_account(900),
        );
        w.without_subids.push("stratum-node".into());
    });
    let mut exec = h.clone();
    // Tenant absent: the dry run skips item 3 and passes; the real run makes the tenant, then stops.
    let dry = exec
        .run(&Command::reading(
            "stratum-instance",
            &["forum", "host", "prepare", "--dry-run"],
        ))
        .unwrap();
    assert_eq!(dry.code, 0);
    let real = exec
        .run(&Command::changing(
            "stratum-instance",
            &["forum", "host", "prepare"],
        ))
        .unwrap();
    assert_eq!(real.code, 1);
    assert!(real.stderr.contains("item 3") && h.0.borrow().accounts.contains_key("stratum-jobs"));
    // Tenant present: even the dry run stops.
    let dry = exec
        .run(&Command::reading(
            "stratum-instance",
            &["forum", "host", "prepare", "--dry-run"],
        ))
        .unwrap();
    assert_eq!(dry.code, 1);
}

// ---- N1 to N5 ----

#[test]
fn n1_the_typed_tenant_name_prompt_says_what_the_dry_run_hides() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let run = run_agreeing(&h, tmp.path(), &options());
    run.result.unwrap();
    assert!(
        run.out.contains("would run: useradd")
            && run.out.contains("adds subordinate ID ranges")
            && run.out.contains("loginctl enable-linger")
            && run.out.contains("after you type the name"),
        "{}",
        run.out
    );
}

#[test]
fn n2_yes_never_answers_the_public_key_questions() {
    let tmp = tempfile::tempdir().unwrap();
    // No terminal: stopped at the key question, nothing recorded.
    let h = host(tmp.path());
    let run = run_with_yes(&h, tmp.path(), &options(), ScriptedPrompter::none());
    let err = run.result.unwrap_err();
    assert_eq!(err.exit_code(), 3);
    assert!(
        err.message().contains("Is this your public key?"),
        "{}",
        err.message()
    );
    assert!(!run.out.contains("Is this your public key? yes (--yes)"));
    // A terminal whose person says no to the recipient question: the flow stops, `--yes` or not.
    let h2 = host(tmp.path());
    let run = run_with_yes(
        &h2,
        tmp.path(),
        &options(),
        ScriptedPrompter::terminal(&["yes", "no"]),
    );
    assert_eq!(run.result.unwrap_err().exit_code(), 3);
    assert_eq!(h2.mutations(), Vec::new());
}

#[test]
fn n3_a_state_file_for_another_instance_is_refused_and_adopted_values_are_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    // The same flow again says what it adopts.
    let again = run_agreeing(&h, tmp.path(), &options());
    again.result.unwrap();
    for shown in [DID, "npub1", &recipient()] {
        assert!(again.out.contains(shown), "{shown}\n{}", again.out);
    }
    // The state names the instance; the same directory for another instance is refused.
    let state = fs::read_to_string(state_path(tmp.path())).unwrap();
    assert!(state.contains("input instance forum"), "{state}");
    fs::write(
        state_path(tmp.path()),
        state.replace("input instance forum", "input instance other"),
    )
    .unwrap();
    let mismatch = run_agreeing(&h, tmp.path(), &options());
    let err = mismatch.result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("written for the instance `other`"),
        "{}",
        err.message()
    );
}

#[test]
fn n3_recorded_values_without_an_instance_name_are_not_adopted() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    run_agreeing(&h, tmp.path(), &options()).result.unwrap();
    let state = fs::read_to_string(state_path(tmp.path())).unwrap();
    let kept: Vec<&str> = state
        .lines()
        .filter(|l| !l.starts_with("input instance "))
        .collect();
    fs::write(state_path(tmp.path()), format!("{}\n", kept.join("\n"))).unwrap();
    let mut opts = options();
    opts.operator = None;
    opts.age_recipient = None;
    // Without a terminal the flow now has to ask for the key again, and cannot.
    let run = run_with_yes(&h, tmp.path(), &opts, ScriptedPrompter::none());
    assert_eq!(run.result.unwrap_err().exit_code(), 3);
}

#[test]
fn n5_a_download_goes_through_a_directory_the_flow_owns_and_is_moved_after_its_digest_is_checked() {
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
    let staging = tmp
        .path()
        .join("state/downloads")
        .to_string_lossy()
        .into_owned();
    let log = h.log();
    let mkdir = log
        .iter()
        .find(|c| c.program_name() == "mkdir")
        .expect("staging made");
    assert_eq!(mkdir.args, ["-m", "0700", "--", &staging]);
    let curl = log.iter().find(|c| c.program_name() == "curl").unwrap();
    let out = curl.args.iter().position(|a| a == "--output").unwrap();
    assert_eq!(curl.args[out + 1], format!("{staging}/slirp4netns.part"));
    // N6: no ~/.curlrc, https only, also after a redirect.
    assert_eq!(curl.args[0], "-q");
    assert!(curl
        .args
        .windows(2)
        .any(|w| w == ["--proto-redir", "=https"]));
    let mv = log.iter().find(|c| c.program_name() == "mv").unwrap();
    assert_eq!(
        mv.args,
        [
            "-T",
            "--",
            &format!("{staging}/slirp4netns.part"),
            "/srv/in/slirp4netns"
        ]
    );
}

#[test]
fn n5_a_destination_that_exists_in_any_form_is_never_written_over() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.planted.push("/srv/in/slirp4netns".into());
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let run = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("already exists at the destination"),
        "{}",
        run.out
    );
    assert!(!names(&h).contains(&"curl".to_owned()) && !names(&h).contains(&"mv".to_owned()));
}

#[test]
fn n5_every_directory_above_the_destination_is_checked_not_only_the_last() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.untrusted
            .insert("/srv".into(), "is a symbolic link".into());
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let err = run_agreeing(&h, tmp.path(), &opts).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("/srv is a symbolic link"),
        "{}",
        err.message()
    );
}

#[test]
fn n5_a_failed_removal_of_a_bad_download_is_reported_not_hidden() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.remove(std::path::Path::new("/srv/in/slirp4netns"));
        w.downloads.insert(
            "https://download.example/slirp4netns".into(),
            "cc".repeat(32),
        );
        // Mutating commands in order: useradd, mkdir, curl, rm.
        w.fail_mutation = Some(3);
    });
    let mut opts = options();
    opts.slirp_url = Some("https://download.example/slirp4netns".into());
    let run = run_agreeing(&h, tmp.path(), &opts);
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("could NOT be deleted") && run.out.contains("rm -f --"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("nothing was kept"));
}

// ---- Second review: X1 to X7, the lock ----

#[test]
fn x1_a_release_or_instance_file_on_a_nosuid_mount_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.nosuid.push(tmp.path().join("release")));
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("mounted nosuid"),
        "{}",
        err.message()
    );
    assert_eq!(h.log(), Vec::new());
    let h = stratum_deploy::testing::FakeHost::healthy();
    h.with(|w| w.nosuid.push("/etc/stratum".into()));
    let err = stratum_deploy::instance::Instance::load(
        &h,
        std::path::Path::new("/etc/stratum/instances"),
        "forum",
    )
    .unwrap_err();
    assert!(
        err.message().contains("mounted nosuid"),
        "{}",
        err.message()
    );
}

#[test]
fn x8_a_mount_whose_flags_cannot_be_read_is_refused_not_trusted() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.unknown_mounts.push(tmp.path().join("release")));
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("cannot tell how") && err.message().contains("release"),
        "{}",
        err.message()
    );
    assert_eq!(h.log(), Vec::new());
    let h = stratum_deploy::testing::FakeHost::healthy();
    h.with(|w| w.unknown_mounts.push("/etc/stratum".into()));
    let err = stratum_deploy::instance::Instance::load(
        &h,
        std::path::Path::new("/etc/stratum/instances"),
        "forum",
    )
    .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("cannot tell how") && err.message().contains("forum.env"),
        "{}",
        err.message()
    );
}

#[test]
fn x6_the_state_directory_is_walked_from_the_root_before_anything_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    untrusted(
        &h,
        &tmp.path().join("state").to_string_lossy(),
        "is owned by user 1000, not by root",
    );
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(
        err.message().contains("state directory"),
        "{}",
        err.message()
    );
    assert_eq!(h.log(), Vec::new());
    assert!(!state_path(tmp.path()).exists());
}

#[test]
fn x3_a_tenant_home_whose_parent_is_missing_fails_preflight_and_the_fake_prepare_stops_at_item_2() {
    use stratum_deploy::exec::{Command, Executor as _};
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.dirs.clear());
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("FAIL tenant-home-parent-missing"),
        "{}",
        run.out
    );
    assert_eq!(h.mutations(), Vec::new());
    let mut exec = h;
    let out = exec
        .run(&Command::changing(
            "stratum-instance",
            &["forum", "host", "prepare"],
        ))
        .unwrap();
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("item 2"), "{}", out.stderr);
}

#[test]
fn x4_the_new_account_is_read_back_and_an_exposed_one_fails_the_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.useradd_leaves_authorized_keys = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("the new account stratum-node is exposed")
            && run.out.contains("account-authorized-keys"),
        "{}",
        run.out
    );
    assert!(!h
        .log()
        .iter()
        .any(|c| c.args.iter().any(|a| a == "prepare")));
}

#[test]
fn x4_an_account_that_cannot_be_read_back_is_an_error_not_user_id_0() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| w.useradd_creates_nothing = true);
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(
        run.out.contains("was not found after useradd"),
        "{}",
        run.out
    );
}

#[test]
fn x7_an_archive_whose_digest_did_not_match_is_never_parsed() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    h.with(|w| {
        w.files.insert(
            "/srv/in/docker-rootless-extras-29.9.2.tgz".into(),
            ("dd".repeat(32), Some(62)),
        );
    });
    let run = run_agreeing(&h, tmp.path(), &options());
    assert_eq!(run.result.unwrap_err().exit_code(), 1);
    assert!(run.out.contains("FAIL extras-checksum"), "{}", run.out);
    assert_eq!(h.0.borrow().elf_probes, Vec::<std::path::PathBuf>::new());
}

#[test]
fn n10_a_second_run_on_the_same_state_directory_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let h = host(tmp.path());
    let inst = stratum_deploy::instance::Instance::load(
        &h,
        std::path::Path::new("/etc/stratum/instances"),
        "forum",
    )
    .unwrap();
    let store = stratum_deploy::state::Store::new(&inst.state_dir, common::me());
    let _held = store.lock().unwrap();
    let err = run_agreeing(&h, tmp.path(), &options()).result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        err.message().contains("another stratum-deploy run"),
        "{}",
        err.message()
    );
    assert!(
        err.message()
            .contains(&format!("process {}", std::process::id())),
        "the holder is named: {}",
        err.message()
    );
    assert_eq!(h.mutations(), Vec::new());
    // A dry run writes nothing and takes no lock.
    let mut opts = options();
    opts.dry_run = true;
    run_with(&h, tmp.path(), &opts, ScriptedPrompter::none())
        .result
        .unwrap();
}
