//! `stratum-sessions` against a real tmux server.
//!
//! Each test starts its own server on a socket in a fresh temporary
//! directory, with an empty configuration file so that no personal tmux
//! configuration is read, and stops only that server when it ends. Every
//! tmux call here names that socket and drops `TMUX` from the environment.
//!
//! Without `tmux` on `PATH` each test says so on standard error and
//! returns: cargo then reports it as passed, so read the output on a
//! machine without tmux.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_stratum-sessions");

/// One private tmux server and the declaration files beside it.
struct Workspace {
    dir: TempDir,
}

impl Workspace {
    /// A fresh workspace, or `None` (with a line on standard error) when
    /// tmux is not installed.
    fn new(test: &str) -> Option<Self> {
        let found = Command::new("tmux")
            .arg("-V")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !found {
            let _ = writeln!(io::stderr(), "skipped {test}: tmux is not installed");
            return None;
        }
        let dir = tempfile::Builder::new()
            .prefix("ss")
            .tempdir()
            .expect("temporary directory");
        fs::write(dir.path().join("tmux.conf"), "").expect("empty tmux configuration");
        Some(Self { dir })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn node(&self, text: &str) {
        fs::write(self.path("node.toml"), text).expect("write the node declaration");
    }

    fn member(&self, text: &str) {
        fs::write(self.path("member.toml"), text).expect("write the member declaration");
    }

    /// The command line of `stratum-sessions` for this workspace.
    fn command(&self, session: &str) -> Command {
        let mut command = Command::new(BIN);
        command
            .arg("--node")
            .arg(self.path("node.toml"))
            .arg("--member")
            .arg(self.path("member.toml"))
            .arg("--socket")
            .arg(self.path("t.sock"))
            .arg("--config")
            .arg(self.path("tmux.conf"))
            .arg("--session")
            .arg(session)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(Stdio::null());
        command
    }

    /// Runs `stratum-sessions` on session `main`.
    fn run(&self, args: &[&str]) -> Output {
        self.command("main")
            .args(args)
            .output()
            .expect("run stratum-sessions")
    }

    /// Runs it and requires exit status 0; returns standard output.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 output")
    }

    /// Runs it with `--json` output and parses that.
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).expect("JSON output")
    }

    /// Runs tmux itself against this workspace's server.
    fn tmux(&self, args: &[&str]) -> String {
        let output = Command::new("tmux")
            .arg("-u")
            .arg("-S")
            .arg(self.path("t.sock"))
            .arg("-f")
            .arg(self.path("tmux.conf"))
            .args(args)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdin(Stdio::null())
            .output()
            .expect("run tmux");
        assert!(
            output.status.success(),
            "tmux {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// One line per window of a session, in the given tmux format.
    fn windows(&self, session: &str, format: &str) -> Vec<String> {
        self.tmux(&["list-windows", "-t", &format!("={session}"), "-F", format])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// `index:name` for every window of `main`.
    fn layout(&self) -> Vec<String> {
        self.windows("main", "#{window_index}:#{window_name}")
    }

    /// Window, pane and process identifiers of every pane of `main`: equal
    /// before and after means nothing was ended, restarted or replaced.
    fn processes(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .tmux(&[
                "list-panes",
                "-s",
                "-t",
                "=main",
                "-F",
                "#{window_id} #{pane_id} #{pane_pid} #{window_name}",
            ])
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // Only this workspace's server, by its own socket.
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(self.path("t.sock"))
            .arg("kill-server")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Waits up to ten seconds for `ready` to hold.
fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn lines(path: &Path) -> usize {
    read(path).lines().count()
}

/// A node declaration of tabs that each run `sleep`, so they stay open.
fn sleepers(tabs: &[(&str, u32)]) -> String {
    let mut text = String::from("schema = \"stratum-sessions/1\"\n");
    for (slug, seconds) in tabs {
        let _ = writeln!(
            text,
            "[[sessions.tabs]]\nslug = \"{slug}\"\ncommand = [\"sleep\", \"{seconds}\"]"
        );
    }
    text
}

fn kinds(report: &Value) -> Vec<String> {
    report["drift"]
        .as_array()
        .expect("drift list")
        .iter()
        .map(|d| {
            format!(
                "{}:{}",
                d["kind"].as_str().unwrap_or("?"),
                d["slug"].as_str().unwrap_or("-")
            )
        })
        .collect()
}

fn actions(report: &Value) -> Vec<String> {
    report["actions"]
        .as_array()
        .expect("action list")
        .iter()
        .map(|a| {
            format!(
                "{} {}",
                a["action"].as_str().unwrap_or("?"),
                a["slug"].as_str().unwrap_or("?")
            )
        })
        .collect()
}

#[test]
fn t16_the_default_declaration_yields_the_documented_eight_tabs_and_a_second_apply_changes_nothing()
{
    let Some(ws) = Workspace::new("t16") else {
        return;
    };
    // No node file: the default built into the binary, which is the file
    // the images install.
    let report = ws.json(&["apply", "--json"]);
    assert_eq!(report["session_created"], true, "the session is new");
    assert_eq!(report["after"]["node"], "built-in", "built-in default used");
    assert_eq!(
        actions(&report),
        [
            "created system",
            "created sessions",
            "created activity",
            "created federation",
            "created alpha",
            "created beta",
            "created gamma",
            "created delta"
        ],
        "eight tabs created in order"
    );
    assert_eq!(report["errors"], serde_json::json!([]), "no errors");
    let seen = ws.windows(
        "main",
        "#{window_index}:#{window_name}:#{@stratum-owned}:#{@stratum-slug}:#{window_active}",
    );
    assert_eq!(
        seen,
        [
            "0:System:1:system:0",
            "1:Sessions:1:sessions:0",
            "2:Activity:1:activity:0",
            "3:Federation:1:federation:0",
            "4:alpha:1:alpha:1",
            "5:beta:1:beta:0",
            "6:gamma:1:gamma:0",
            "7:delta:1:delta:0"
        ],
        "the documented layout: index, name, owned marker, slug, alpha focused"
    );
    assert_eq!(kinds(&report["after"]), Vec::<String>::new(), "no drift");

    let before = ws.processes();
    assert_eq!(before.len(), 8, "eight panes");
    let again = ws.json(&["apply", "--json"]);
    assert_eq!(again["session_created"], false, "the session existed");
    assert_eq!(
        actions(&again),
        Vec::<String>::new(),
        "a second apply does nothing"
    );
    assert_eq!(ws.processes(), before, "same windows, panes and processes");
    assert!(
        ws.ok(&["apply"]).starts_with("nothing to do\n"),
        "and says so"
    );
}

#[test]
fn t17_an_apply_never_restarts_or_closes_a_running_tab_whatever_the_declaration_says() {
    let Some(ws) = Workspace::new("t17") else {
        return;
    };
    ws.node(&format!(
        "{}on_exit = \"restart\"\n",
        sleepers(&[("work", 600), ("gone", 601), ("mon", 602)])
    ));
    ws.ok(&["apply"]);
    let before = ws.processes();
    assert_eq!(before.len(), 3, "three tabs running");

    // Every tab's command changes, one tab is no longer declared, and the
    // member disables another: the strongest flags must still end nothing.
    ws.node(&format!(
        "{}on_exit = \"restart\"\n",
        sleepers(&[("work", 700), ("mon", 702)])
    ));
    ws.member("schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"work\"\norder = 99\n");
    let report = ws.json(&["apply", "--reopen", "--reorder", "--json"]);
    assert_eq!(report["errors"], serde_json::json!([]), "no errors");
    assert_eq!(
        actions(&report),
        ["moved mon"],
        "only a swap of positions; nothing created or restarted"
    );
    assert_eq!(ws.processes(), before, "same windows, panes and processes");
    assert_eq!(
        kinds(&report["after"]),
        ["changed:mon", "changed:work", "undeclared:gone"],
        "what was not fixed is reported"
    );
    assert_eq!(
        ws.layout(),
        ["0:mon", "1:gone", "2:work"],
        "declared tabs swapped, the rest in place"
    );
}

#[test]
fn t18_an_exited_restart_tab_is_started_again_and_a_closed_tab_is_left_until_reopened() {
    let Some(ws) = Workspace::new("t18") else {
        return;
    };
    let mon_log = ws.path("mon.log");
    let gone_log = ws.path("gone.log");
    ws.node(&format!(
        r#"schema = "stratum-sessions/1"
[[sessions.tabs]]
slug = "keep"
command = ["sleep", "600"]
[[sessions.tabs]]
slug = "mon"
command = ["/bin/sh", "-c", 'echo run >> "$0"; exit 3', "{}"]
on_exit = "restart"
[[sessions.tabs]]
slug = "gone"
command = ["/bin/sh", "-c", 'echo run >> "$0"', "{}"]
"#,
        mon_log.display(),
        gone_log.display()
    ));
    ws.ok(&["apply"]);
    let state = |slug: &str| -> String {
        let listing = ws.json(&["list", "--json"]);
        let tab = listing["tabs"]
            .as_array()
            .expect("tabs")
            .iter()
            .find(|t| t["slug"] == slug)
            .expect("declared tab")
            .clone();
        format!(
            "{}:{}",
            tab["state"].as_str().unwrap_or("?"),
            tab["exit_status"]
        )
    };
    wait_for("mon to exit and gone to close", || {
        state("mon") == "exited:3" && state("gone") == "closed:null"
    });
    assert_eq!((lines(&mon_log), lines(&gone_log)), (1, 1), "each ran once");
    let keep = ws.processes();

    let report = ws.json(&["apply", "--json"]);
    assert_eq!(
        actions(&report),
        ["restarted mon"],
        "only the restart tab is started again"
    );
    assert_eq!(
        kinds(&report["after"]),
        ["closed:gone"],
        "the closed tab is reported"
    );
    wait_for("mon's second run", || lines(&mon_log) == 2);
    assert_eq!(lines(&gone_log), 1, "the closed tab did not run again");
    assert_eq!(
        ws.processes()
            .iter()
            .filter(|l| l.ends_with(" keep"))
            .count(),
        keep.iter().filter(|l| l.ends_with(" keep")).count(),
        "the running tab is still there"
    );

    wait_for("mon to exit again", || state("mon") == "exited:3");
    let report = ws.json(&["apply", "--reopen", "--json"]);
    assert_eq!(
        actions(&report),
        ["restarted mon", "created gone"],
        "--reopen opens the closed tab again"
    );
    wait_for("gone's second run", || lines(&gone_log) == 2);
}

#[test]
fn t19_a_member_adds_disables_and_reorders_and_their_own_windows_are_not_touched() {
    let Some(ws) = Workspace::new("t19") else {
        return;
    };
    ws.node(&sleepers(&[("a", 600), ("b", 601), ("c", 602)]));
    ws.ok(&["apply"]);
    // A window the member opened by hand.
    ws.tmux(&[
        "new-window",
        "-d",
        "-t",
        "=main:7",
        "-n",
        "scratch",
        "--",
        "sleep",
        "900",
    ]);
    let before = ws.processes();

    ws.member(
        r#"schema = "stratum-sessions/1"
[[sessions.tabs]]
slug = "c"
order = 1
[[sessions.tabs]]
slug = "b"
enabled = false
[[sessions.tabs]]
slug = "mine"
name = "Mine"
command = ["sleep", "950"]
order = 15
"#,
    );
    let report = ws.json(&["apply", "--json"]);
    assert_eq!(
        actions(&report),
        ["created mine"],
        "the member's tab is created"
    );
    assert_eq!(
        ws.layout(),
        ["0:a", "1:b", "2:c", "7:scratch", "8:Mine"],
        "created after the last window; nothing else moved"
    );
    assert_eq!(
        kinds(&report["after"]),
        ["undeclared:b", "order:-"],
        "the disabled tab and the order are reported, not fixed"
    );

    let report = ws.json(&["apply", "--reorder", "--json"]);
    assert_eq!(actions(&report), ["moved c"], "one swap");
    assert_eq!(
        ws.layout(),
        ["0:c", "1:b", "2:a", "7:scratch", "8:Mine"],
        "declared tabs in declared order; the disabled tab and the member's window keep their index"
    );
    assert_eq!(
        kinds(&report["after"]),
        ["undeclared:b"],
        "order drift is gone"
    );
    let after = ws.processes();
    for line in &before {
        assert!(
            after.contains(line),
            "still running after the reorder: {line}"
        );
    }
    assert_eq!(
        ws.windows("main", "#{window_name}:#{window_active}")
            .iter()
            .filter(|l| l.ends_with(":1"))
            .collect::<Vec<_>>(),
        ["a:1"],
        "the member's current window is still current after the swap"
    );
}

#[test]
fn t20_send_delivers_text_exactly_whatever_it_contains() {
    let Some(ws) = Workspace::new("t20") else {
        return;
    };
    let sink = ws.path("sink.txt");
    ws.node(&format!(
        r#"schema = "stratum-sessions/1"
[[sessions.tabs]]
slug = "sink"
command = ["/bin/sh", "-c", 'cat > "$0"', "{}"]
[[sessions.tabs]]
slug = "done"
command = ["/bin/sh", "-c", "exit 0"]
on_exit = "restart"
"#,
        sink.display()
    ));
    ws.ok(&["apply"]);
    let pwned = ws.path("PWNED");
    // Shell syntax, tmux formats, tmux's own separator, and a trailing `;`
    // that tmux's argument parser would swallow.
    let first = format!(
        "echo \"a;b\" $HOME #{{pane_id}} 'q' $(touch {p}) `touch {p}` \\; ; kill-server ;",
        p = pwned.display()
    );
    ws.ok(&["send", "--pause-ms", "0", "sink", &first]);
    wait_for("the first line", || lines(&sink) == 1);

    // Several lines from standard input, the last one typed by Enter.
    let mut child = ws
        .command("main")
        .args(["send", "--pause-ms", "0", "sink", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .expect("run send");
    child
        .stdin
        .take()
        .expect("standard input")
        .write_all(b"two;\nthree \\;")
        .expect("write the text");
    assert!(
        child.wait().expect("send ends").success(),
        "send from standard input"
    );
    wait_for("three more lines", || lines(&sink) == 3);

    // Without Enter the text waits on the line; the next send completes it.
    ws.ok(&["send", "--no-enter", "sink", "four "]);
    ws.ok(&["send", "--pause-ms", "0", "sink", "five"]);
    wait_for("the last line", || lines(&sink) == 4);
    assert_eq!(
        read(&sink),
        format!("{first}\ntwo;\nthree \\;\nfour five\n"),
        "every byte as sent"
    );
    assert!(!pwned.exists(), "nothing in the text was run");
    assert_eq!(
        ws.layout(),
        ["0:sink", "1:done"],
        "the server and both tabs are still there"
    );

    let unknown = ws.run(&["send", "nope", "x"]);
    assert_eq!(unknown.status.code(), Some(1), "an unknown slug exits 1");
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("no open tab has the slug `nope`; open tabs: sink, done"),
        "and names the open tabs"
    );
    let exited = ws.run(&["send", "done", "x"]);
    assert_eq!(exited.status.code(), Some(1), "an exited tab exits 1");
    assert!(
        String::from_utf8_lossy(&exited.stderr).contains("tab `done` has exited"),
        "and says why"
    );
}

#[test]
fn t21_declared_arguments_and_variables_reach_the_command_as_written() {
    let Some(ws) = Workspace::new("t21") else {
        return;
    };
    let seen = ws.path("seen.txt");
    let pwned = ws.path("PWNED");
    let hostile = [
        "x;".to_owned(),
        ";".to_owned(),
        "#{pane_id}".to_owned(),
        format!("$(touch {})", pwned.display()),
        format!("`touch {}`", pwned.display()),
        "; kill-server".to_owned(),
        "a  b".to_owned(),
        "-t".to_owned(),
    ];
    let quoted: Vec<String> = hostile.iter().map(|a| format!("'{a}'")).collect();
    ws.node(&format!(
        r#"schema = "stratum-sessions/1"
[[sessions.tabs]]
slug = "probe"
command = ["/bin/sh", "-c", 'printf "%s\n" "$STRATUM_TAB" "$STRATUM_SESSION" "$PROBE_VALUE" "${{PROBE_UNSET-unset}}" "$@" > "$0"; exec sleep 600', '{}', {}]
env = ["PROBE_VALUE", "PROBE_UNSET"]
[[sessions.tabs]]
slug = "one"
command = ['sleep 600; touch {}']
"#,
        seen.display(),
        quoted.join(", "),
        pwned.display()
    ));
    let output = ws
        .command("main")
        .args(["apply", "--json"])
        .env("PROBE_VALUE", "v $(id) ;")
        .env_remove("PROBE_UNSET")
        .output()
        .expect("run apply");
    assert!(output.status.success(), "apply succeeds");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report");
    wait_for("the probe to write", || lines(&seen) == 4 + hostile.len());
    let mut want = vec![
        "probe".to_owned(),
        "main".to_owned(),
        "v $(id) ;".to_owned(),
        "unset".to_owned(),
    ];
    want.extend(hostile.iter().cloned());
    assert_eq!(
        read(&seen).lines().collect::<Vec<_>>(),
        want,
        "the tab's own variables, the named variable's value, and every argument, unchanged"
    );
    assert!(
        !pwned.exists(),
        "no argument was run by a shell, and a one-argument command is not a script"
    );
    let notes = report["after"]["notes"].to_string();
    assert!(
        notes.contains("PROBE_UNSET is not set in this environment"),
        "an unset variable is noted: {notes}"
    );
    assert!(
        !report.to_string().contains("v $(id)"),
        "no variable value is in the report"
    );
    // The one-argument command names no program, so its tab closes; the
    // probe is still running.
    wait_for("the one-argument tab to close", || {
        ws.layout() == ["0:probe"]
    });
}

#[test]
fn t23_a_refused_member_file_does_not_stop_an_apply() {
    let Some(ws) = Workspace::new("t23") else {
        return;
    };
    ws.node(&sleepers(&[("a", 600), ("b", 601)]));
    ws.member(
        "schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"mine\"\nenv = [\"TOKEN=hunter2\"]\n",
    );
    let output = ws.run(&["apply", "--json"]);
    assert_eq!(output.status.code(), Some(0), "apply still exits 0");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let report: Value = serde_json::from_str(&text).expect("JSON report");
    assert_eq!(ws.layout(), ["0:a", "1:b"], "the node's default is applied");
    let refusal = report["after"]["member_error"].as_str().expect("refusal");
    assert!(
        refusal.contains("secrets are referenced by name"),
        "{refusal}"
    );
    assert!(
        !text.contains("hunter2"),
        "the literal value is not in the report"
    );

    let check = ws.run(&["check"]);
    assert_eq!(check.status.code(), Some(1), "check exits 1");
    let complaint = String::from_utf8_lossy(&check.stderr).into_owned();
    assert!(
        complaint.contains("the member's declaration is refused"),
        "{complaint}"
    );
    assert!(!complaint.contains("hunter2"), "nor in check's message");

    ws.member("schema = \"stratum-sessions/1\"\n[[sessions.tabs]]\nslug = \"mine\"\n");
    assert!(
        ws.ok(&["check"]).ends_with("ok: 3 tabs\n"),
        "a repaired file passes"
    );
}

#[test]
fn t24_applies_started_together_create_each_tab_once_and_a_second_session_is_separate() {
    let Some(ws) = Workspace::new("t24") else {
        return;
    };
    ws.node(&sleepers(&[("a", 600), ("b", 601), ("c", 602)]));
    let children: Vec<_> = (0..4)
        .map(|_| {
            ws.command("main")
                .arg("apply")
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("start apply")
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().expect("apply ends");
        assert!(
            output.status.success(),
            "apply failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(ws.layout(), ["0:a", "1:b", "2:c"], "three tabs, not twelve");

    let before = ws.processes();
    let output = ws
        .command("second")
        .arg("apply")
        .output()
        .expect("apply to a second session");
    assert!(output.status.success(), "second session applied");
    assert_eq!(
        ws.windows("second", "#{window_index}:#{window_name}"),
        ["0:a", "1:b", "2:c"],
        "the second session has its own tabs"
    );
    assert_eq!(ws.processes(), before, "the first session is untouched");
}

#[test]
fn t25_list_without_a_server_reports_every_tab_missing_and_starts_nothing() {
    let Some(ws) = Workspace::new("t25") else {
        return;
    };
    ws.node(&sleepers(&[("a", 600), ("b", 601)]));
    let listing = ws.json(&["list", "--json"]);
    assert_eq!(listing["running"], false, "no session");
    let states: Vec<&str> = listing["tabs"]
        .as_array()
        .expect("tabs")
        .iter()
        .map(|t| t["state"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(states, ["missing", "missing"], "every tab missing");
    assert!(
        ws.ok(&["list"]).contains("(not running)"),
        "the plain listing says so"
    );
    assert!(
        ws.ok(&["pick"]).contains("is not running"),
        "pick says so too"
    );
    let send = ws.run(&["send", "a", "x"]);
    assert_eq!(send.status.code(), Some(1), "send exits 1");
    assert!(!ws.path("t.sock").exists(), "no server was started");

    // With a server and no terminal, pick prints the list and selects nothing.
    ws.ok(&["apply"]);
    let active = ws.windows("main", "#{window_name}:#{window_active}");
    let picked = ws.ok(&["pick"]);
    assert_eq!(picked.lines().count(), 2, "one line per window: {picked}");
    assert_eq!(
        ws.windows("main", "#{window_name}:#{window_active}"),
        active,
        "nothing selected"
    );
}

#[test]
fn t26_the_driver_issues_only_commands_that_end_nothing() {
    // Every tmux command the binary can issue is named in src/tmux.rs.
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tmux.rs"))
        .expect("read src/tmux.rs");
    let allowed = [
        "has-session",
        "list-panes",
        "display-message",
        "new-session",
        "new-window",
        "respawn-pane",
        "set-option",
        "select-window",
        "swap-window",
        "load-buffer",
        "paste-buffer",
        "delete-buffer",
        "send-keys",
    ];
    let mut found = 0usize;
    for marker in ["Line::new(\"", ".then(\""] {
        for (at, _) in source.match_indices(marker) {
            let rest = &source[at + marker.len()..];
            let command = &rest[..rest.find('"').expect("closing quote")];
            assert!(
                allowed.contains(&command),
                "tmux command `{command}` is not on the list"
            );
            found += 1;
        }
    }
    assert!(found >= allowed.len(), "the scan found the calls ({found})");
    assert!(
        !source.contains("\"-k\""),
        "no call passes -k, which ends a running command"
    );
    for other in ["main.rs", "pick.rs", "plan.rs", "declare.rs"] {
        let text = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join(other),
        )
        .expect("read a source file");
        assert!(
            !text.contains("Line::new(") && !text.contains("Command::new("),
            "{other} starts no process and builds no tmux command"
        );
    }
}
