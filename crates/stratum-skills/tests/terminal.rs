//! What a file written by somebody else says reaches the terminal and the
//! log as text: no control character acts on it, and none starts a line.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// An escape sequence of each range and a line end, as TOML and JSON both
/// write them.
const HOSTILE: &str = r"\u001b[31mx\u009b31m\nFORGED";
/// How it is shown.
const SHOWN: &str = r"\u{1b}[31mx\u{9b}31m\nFORGED";

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    /// A reviewed store with the skill `good`, an empty registry and an
    /// empty home.
    fn new() -> Self {
        let it = Self {
            tmp: tempfile::tempdir().expect("tempdir"),
        };
        for dir in ["module/good", "member", "sockets", "home/.claude"] {
            fs::create_dir_all(it.path(dir)).expect("mkdir");
        }
        it.write(
            "module/good/SKILL.md",
            "---\nname: good\ndescription: d\n---\n",
        );
        it.write(
            "module/catalogue.toml",
            "[[skill]]\nname = \"good\"\naction = \"keep\"\nclass = \"prompt\"\n",
        );
        it.write("mcp.json", r#"{"mcpServers":{}}"#);
        let out = it.run(&["build", "--module", "module", "--out", "store"]);
        assert!(out.status.success(), "{}", all(&out));
        it
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn write(&self, rel: &str, text: &str) {
        fs::write(self.path(rel), text).expect("write");
    }

    /// The member index with one entry.
    fn member_index(&self, digest: &str, origin: &str) {
        self.write(
            "member/index.json",
            &format!(
                r#"{{"version":1,"skills":[{{"name":"mine","digest":"{digest}","provenance":"member:mine","origin":"{origin}","class":"member","tier0":false,"description":"d","commands":[],"sidecars":[],"mcp":[],"credentials":[],"egress_hosts":[],"skill_md_bytes":1}}]}}"#
            ),
        );
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
            .args(args)
            .current_dir(self.tmp.path())
            .env_remove("STRATUM_SKILLS_MEMBER_STORE")
            .env_remove("RUST_BACKTRACE")
            .env_remove("RUST_LIB_BACKTRACE")
            .stdin(Stdio::null())
            .output()
            .expect("run stratum-skills")
    }

    /// `project` into the empty home.
    fn project(&self, extra: &[&str]) -> Output {
        let mut args = vec![
            "project",
            "--home",
            "home",
            "--mcp",
            "mcp.json",
            "--store",
            "store",
            "--sidecars",
            "sockets",
            "--member-apps",
            "sockets",
            "--state",
            "ledger.json",
        ];
        args.extend(extra);
        self.run(&args)
    }
}

impl Drop for Fixture {
    /// `build` makes the skills in its store read-only, and a directory
    /// nobody may write to cannot be emptied.
    fn drop(&mut self) {
        Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(self.tmp.path())
            .status()
            .ok();
    }
}

fn all(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// `out` shows the hostile text, whole and as escapes.
fn assert_safe(case: &str, out: &Output) {
    assert_shown(case, out, SHOWN);
}

/// `out` holds `shown`, no control character and no forged line.
fn assert_shown(case: &str, out: &Output, shown: &str) {
    let all = all(out);
    assert!(
        !all.contains(|c: char| c.is_control() && c != '\n'),
        "{case}: {all:?}"
    );
    assert!(
        all.lines()
            .all(|line| !line.trim_start().starts_with("FORGED")),
        "{case}: {all:?}"
    );
    assert!(all.contains(shown), "{case}: {all:?}");
}

#[test]
fn a_bad_origin_in_the_member_index_is_escaped_in_the_log_of_serve() {
    let f = Fixture::new();
    f.member_index("sha256:0", HOSTILE);
    let out = f.run(&[
        "serve",
        "--store",
        "store",
        "--member-store",
        "member",
        "--sidecars",
        "sockets",
        "--member-apps",
        "sockets",
    ]);
    assert_safe("serve", &out);
}

#[test]
fn a_bad_origin_in_the_member_index_is_escaped_by_project() {
    let f = Fixture::new();
    f.member_index("sha256:0", HOSTILE);
    assert_safe("project", &f.project(&["--member-store", "member"]));
}

#[test]
fn add_escapes_what_the_member_index_says() {
    let f = Fixture::new();
    let add = [
        "add",
        "module/good",
        "--name",
        "mine",
        "--store",
        "store",
        "--member-store",
        "member",
    ];
    f.member_index("sha256:0", HOSTILE);
    assert_safe("bad origin", &f.run(&add));
    f.member_index(HOSTILE, "member");
    assert_safe("previous digest", &f.run(&add));
}

#[test]
fn what_a_profile_is_refused_for_is_escaped() {
    let f = Fixture::new();
    let feature = "schema = \"stratum-profile/1\"\n[[feature]]\nname = \"ok\"\n";
    let hook = |harness: &str, event: &str| {
        format!(
            "{feature}[[feature.hook]]\nharness = \"{harness}\"\nevent = \"{event}\"\ncommand = \"x\"\n"
        )
    };
    for (case, profile) in [
        ("schema", format!("schema = \"{HOSTILE}\"\n")),
        ("unknown key", format!("{feature}\"{HOSTILE}\" = 1\n")),
        (
            "feature",
            format!("schema = \"stratum-profile/1\"\n[[feature]]\nname = \"{HOSTILE}\"\n"),
        ),
        ("requires", format!("{feature}requires = [\"{HOSTILE}\"]\n")),
        ("env", format!("{feature}env = [\"{HOSTILE}\"]\n")),
        ("replaces", format!("{feature}replaces = [\"{HOSTILE}\"]\n")),
        (
            "server",
            format!("{feature}[feature.mcp.\"{HOSTILE}\"]\ncommand = \"x\"\n"),
        ),
        ("harness", hook(HOSTILE, "Stop")),
        ("event", hook("claude", HOSTILE)),
        (
            "setting",
            format!(
                "{feature}[[feature.setting]]\nharness = \"claude\"\nkey = \"{HOSTILE}\"\nvalue = 1\n"
            ),
        ),
        (
            "resolve",
            format!(
                "{feature}[[resolve]]\nharness = \"claude\"\nkey = \"{HOSTILE}\"\nowner = \"ok\"\n"
            ),
        ),
    ] {
        f.write("profile.toml", &profile);
        let out = f.run(&["profile", "check", "--profile", "profile.toml"]);
        assert!(!out.status.success(), "{case}");
        assert_safe(case, &out);
    }
}

#[test]
fn project_escapes_what_a_profile_requires_and_what_a_hook_runs() {
    let f = Fixture::new();
    f.write(
        "profile.toml",
        &format!(
            "schema = \"stratum-profile/1\"\n[[feature]]\nname = \"ok\"\nrequires = [\"command:{HOSTILE}\"]\n"
        ),
    );
    assert_safe("requires", &f.project(&["--profile", "profile.toml"]));

    let f = Fixture::new();
    f.write(
        "home/.claude/settings.json",
        &format!(
            r#"{{"hooks":{{"Stop":[{{"hooks":[{{"type":"command","command":"/nonexistent/{HOSTILE}"}}]}}]}}}}"#
        ),
    );
    assert_safe("hook", &f.project(&[]));
}

#[test]
fn what_a_tool_groups_file_is_refused_for_is_escaped() {
    let f = Fixture::new();
    let schema = "schema = \"stratum-tool-groups/1\"\n";
    for (case, groups) in [
        ("schema", format!("schema = \"{HOSTILE}\"\n")),
        ("unknown key", format!("{schema}\"{HOSTILE}\" = 1\n")),
        (
            "group",
            format!("{schema}[group.\"{HOSTILE}\"]\ntools = [\"a\"]\n"),
        ),
        (
            "tool",
            format!("{schema}[group.g]\ntools = [\"{HOSTILE}\"]\n"),
        ),
    ] {
        f.write("groups.toml", &groups);
        let out = f.run(&["tool-filter", "--tools", "groups.toml", "--check"]);
        assert!(!out.status.success(), "{case}");
        assert_safe(case, &out);
    }
}

#[test]
fn tool_filter_escapes_the_tool_names_of_a_server() {
    let f = Fixture::new();
    f.write(
        "groups.toml",
        "schema = \"stratum-tool-groups/1\"\n[group.g]\ntools = [\"a\"]\n",
    );
    // Answers the audit, which asks, and the filter, whose client is gone.
    f.write(
        "server.sh",
        &format!(
            "read a\necho '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"serverInfo\":{{\"name\":\"f\"}}}}}}'\n\
             read b\nread c\n\
             cat <<'END'\n{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"tools\":[{{\"name\":\"{HOSTILE}\"}}]}}}}\nEND\n\
             read d\n"
        ),
    );
    let command = ["--", "/bin/sh", "server.sh"];
    let mut args = vec!["tool-filter", "--tools", "groups.toml", "--audit"];
    args.extend(command);
    assert_safe("audit", &f.run(&args));

    let mut args = vec!["tool-filter", "--tools", "groups.toml", "--grant", "g"];
    args.extend(command);
    let out = with_input(
        f.tmp.path(),
        &args,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n\
         {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
         {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
    );
    assert_safe("filter", &out);
}

/// Runs the command with `input`, and closes it once an answer to the last
/// request came back.
fn with_input(dir: &Path, args: &[&str], input: &str) -> Output {
    use std::io::{BufRead, BufReader, Read, Write};
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run stratum-skills");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input.as_bytes()).expect("write");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    for _ in 0..2 {
        let mut line = String::new();
        stdout.read_line(&mut line).expect("an answer");
    }
    drop(stdin);
    let mut stderr = Vec::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_end(&mut stderr)
        .expect("read");
    Output {
        status: child.wait().expect("wait"),
        stdout: Vec::new(),
        stderr,
    }
}

#[test]
fn the_json_of_audit_escapes_the_upper_control_characters_and_keeps_the_value() {
    let f = Fixture::new();
    let said = "a \u{9b}31m \u{7f} \u{1b}[31m é";
    fs::create_dir_all(f.path("skills/odd")).expect("mkdir");
    f.write(
        "skills/odd/SKILL.md",
        &format!("---\nname: odd\ndescription: {said}\n---\n"),
    );
    let printed = f.run(&["audit", "skills"]);
    assert!(printed.status.success(), "{}", all(&printed));
    let written = f.run(&["audit", "skills", "--out", "audit.json"]);
    assert!(written.status.success(), "{}", all(&written));
    for json in [
        String::from_utf8(printed.stdout).expect("utf-8"),
        fs::read_to_string(f.path("audit.json")).expect("read"),
    ] {
        assert!(
            !json.contains(|c: char| c.is_control() && c != '\n'),
            "{json:?}"
        );
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value[0]["description"], said);
    }
}

#[test]
fn project_escapes_the_line_of_a_codex_config_it_cannot_read() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("home/.codex")).expect("mkdir");
    f.write(
        "home/.codex/config.toml",
        "x = \"\u{1b}[31mx\u{9b}31m\" bad\n",
    );
    let out = f.project(&[]);
    assert!(!out.status.success());
    assert_shown("config.toml", &out, r#"x = "\u{1b}[31mx\u{9b}31m" bad"#);
}

#[test]
fn project_escapes_what_its_ledger_says() {
    let f = Fixture::new();
    for (case, ledger) in [
        ("schema", format!(r#"{{"schema":"{HOSTILE}"}}"#)),
        (
            "unknown field",
            format!(r#"{{"schema":"stratum-ledger/1","{HOSTILE}":1}}"#),
        ),
    ] {
        f.write("ledger.json", &ledger);
        let out = f.project(&[]);
        assert!(!out.status.success(), "{case}");
        assert_safe(case, &out);
    }
}

#[test]
fn tool_filter_escapes_the_error_of_a_server() {
    let f = Fixture::new();
    f.write(
        "groups.toml",
        "schema = \"stratum-tool-groups/1\"\n[group.g]\ntools = [\"a\"]\n",
    );
    f.write(
        "server.sh",
        &format!(
            "read a\ncat <<'END'\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{{\"code\":-1,\"message\":\"{HOSTILE}\"}}}}\nEND\nread b\n"
        ),
    );
    let out = f.run(&[
        "tool-filter",
        "--tools",
        "groups.toml",
        "--audit",
        "--",
        "/bin/sh",
        "server.sh",
    ]);
    assert!(!out.status.success());
    // JSON has its own escapes below U+0020 and leaves U+009B as it is.
    assert_shown("error", &out, r"\u001b[31mx\u{9b}31m\nFORGED");
}

#[test]
fn bundle_escapes_the_names_in_its_tools_file() {
    // `bundle` lists the store before it reads a layer.
    if !std::path::Path::new("/nix/store").is_dir() {
        eprintln!("skipped: no /nix/store on this machine");
        return;
    }
    let f = Fixture::new();
    f.write("Dockerfile.in", "# @LAYERS@\n");
    let layer = format!("[[layer]]\nname = \"l{HOSTILE}\"\ntools = []\n");
    for (case, tools, flag, shown) in [
        ("layer", layer.clone(), None, "layer 01-l"),
        (
            "not found",
            format!("[[layer]]\nname = \"l\"\ntools = [\"no{HOSTILE}\"]\n"),
            None,
            "not found: no",
        ),
        (
            "prune list ignored",
            format!("{layer}prune_env = [\"torch\"]\n"),
            Some("--keep-gpu-packages"),
            "layer l",
        ),
        (
            "required",
            format!("required = [\"no{HOSTILE}\"]\nlayer = []\n"),
            None,
            "missing required tool no",
        ),
        (
            "extra",
            format!("{layer}[extra]\nfiles = [\"/no{HOSTILE}\"]\n"),
            None,
            "extra file missing: /no",
        ),
    ] {
        f.write("tools.toml", &tools);
        let mut args = vec![
            "bundle",
            "--tools",
            "tools.toml",
            "--template",
            "Dockerfile.in",
            "--out",
            "context",
        ];
        args.extend(flag);
        assert_shown(case, &f.run(&args), &format!("{shown}{SHOWN}"));
    }
}

#[test]
fn a_name_in_the_index_of_the_reviewed_store_is_safe_to_print() {
    let f = Fixture::new();
    let entry = |name: &str, command: &str| {
        format!(
            r#"{{"name":"{name}{HOSTILE}","digest":"sha256:0","provenance":"node:x","origin":"reviewed","class":"prompt","tier0":true,"description":"d","commands":[{command}],"sidecars":[],"mcp":[],"credentials":[],"egress_hosts":[],"skill_md_bytes":1}}"#
        )
    };
    f.write(
        "store/index.json",
        &format!(
            r#"{{"version":1,"skills":[{},{}]}}"#,
            entry("here", ""),
            entry("gone", r#""no-such-command""#)
        ),
    );
    let out = f.run(&[
        "check",
        "--store",
        "store",
        "--mcp",
        "mcp.json",
        "--sidecars",
        "sockets",
    ]);
    // In a table a control character is a space.
    assert_shown("check", &out, "| here [31mx 31m FORGED |");
    let out = f.project(&[]);
    assert_shown("linked", &out, &format!("tier 0 linked: here{SHOWN};"));
    assert_shown("unavailable", &out, &format!("unavailable: gone{SHOWN};"));
}

#[test]
fn project_escapes_the_place_a_linked_settings_file_leads_to() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let f = Fixture::new();
    let odd = f.path("home/odd\u{1b}[31mx\u{9b}31m\nFORGED");
    fs::create_dir(&odd).expect("mkdir");
    fs::write(odd.join("claude.json"), "{}").expect("write");
    symlink(odd.join("claude.json"), f.path("home/.claude.json")).expect("symlink");
    fs::set_permissions(&odd, fs::Permissions::from_mode(0o500)).expect("chmod");
    // Root writes there all the same, and then there is no error to read.
    if fs::write(odd.join("probe"), "").is_ok() {
        eprintln!("skipped: permissions do not hold for this user");
        return;
    }
    let out = f.project(&[]);
    fs::set_permissions(&odd, fs::Permissions::from_mode(0o700)).expect("chmod");
    assert!(!out.status.success());
    assert_safe("link", &out);
}
