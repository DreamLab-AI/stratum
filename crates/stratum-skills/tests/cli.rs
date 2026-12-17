//! The `stratum-skills` binary run as a command: exit statuses, the limits'
//! flags and variables, and the output of `check` and `project` on a node
//! with no member store (contract cases S6 and S9).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const MEMBER_STORE: &str = "STRATUM_SKILLS_MEMBER_STORE";
const MAX_BYTES: &str = "STRATUM_SKILLS_MEMBER_MAX_BYTES";
const MAX_SKILLS: &str = "STRATUM_SKILLS_MEMBER_MAX_SKILLS";

/// Runs the binary with none of the member store's variables set, then
/// `env`. The backtrace variables are cleared too: with one set, an error is
/// printed with a backtrace after its message.
fn run(args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stratum-skills"));
    cmd.args(args)
        .env_remove(MEMBER_STORE)
        .env_remove(MAX_BYTES)
        .env_remove(MAX_SKILLS)
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LIB_BACKTRACE");
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.output().expect("run stratum-skills")
}

struct Node {
    tmp: tempfile::TempDir,
}

impl Node {
    /// A reviewed store built by the binary itself, carrying `alpha` (Tier
    /// 0, needs nothing) and `beta` (needs a command that is not there).
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let node = Self { tmp };
        for name in ["alpha", "beta"] {
            let dir = node.path("src").join(name);
            fs::create_dir_all(&dir).expect("mkdir");
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: reviewed\n---\n"),
            )
            .expect("write");
        }
        fs::write(
            node.path("catalogue.toml"),
            "[[skill]]\nname = \"alpha\"\naction = \"keep\"\nclass = \"prompt\"\ntier0 = true\n\n\
             [[skill]]\nname = \"beta\"\naction = \"keep\"\nclass = \"prompt\"\n\
             commands = [\"stratum-test-absent-tool\"]\n",
        )
        .expect("write");
        fs::write(node.path("mcp.json"), r#"{"mcpServers":{}}"#).expect("write");
        let built = run(
            &[
                "build",
                "--source",
                &node.arg("src"),
                "--catalogue",
                &node.arg("catalogue.toml"),
                "--out",
                &node.arg("reviewed"),
            ],
            &[],
        );
        assert!(built.status.success(), "build: {}", stderr(&built));
        node
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn arg(&self, rel: &str) -> String {
        self.path(rel).to_string_lossy().into_owned()
    }

    /// A skill directory whose stored tree is a little over `payload` bytes.
    fn skill(&self, name: &str, payload: usize) -> String {
        let dir = self.path("work").join(name);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: made here\nrequires_tools: []\n\
                 requires_credentials: []\n---\n"
            ),
        )
        .expect("write");
        fs::write(dir.join("data.bin"), vec![b'x'; payload]).expect("write");
        dir.to_string_lossy().into_owned()
    }

    /// `add <dir>` into this node's member store, with extra arguments.
    fn add(&self, dir: &str, extra: &[&str], env: &[(&str, &str)]) -> Output {
        let (reviewed, member) = (self.arg("reviewed"), self.arg("member"));
        let mut args = vec!["add", dir, "--store", &reviewed, "--member-store", &member];
        args.extend_from_slice(extra);
        run(&args, env)
    }

    fn member_names(&self) -> Vec<String> {
        let Ok(text) = fs::read_to_string(self.path("member/index.json")) else {
            return Vec::new();
        };
        let index: serde_json::Value = serde_json::from_str(&text).expect("index");
        index["skills"]
            .as_array()
            .expect("skills")
            .iter()
            .map(|s| s["name"].as_str().expect("name").to_owned())
            .collect()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Every file under `root` with its bytes, sorted; links as their targets.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            let path = e.path();
            let meta = path.symlink_metadata().expect("stat");
            if meta.is_symlink() {
                let to = fs::read_link(&path).expect("readlink");
                out.push((path, to.to_string_lossy().into_owned().into_bytes()));
            } else if meta.is_dir() {
                out.push((path.clone(), Vec::new()));
                walk(&path, out);
            } else {
                out.push((path.clone(), fs::read(&path).expect("read")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out.sort();
    out
}

#[test]
fn s9_a_full_member_store_exits_3_says_why_and_changes_nothing() {
    let n = Node::new();
    let first = n.add(&n.skill("first", 1000), &[], &[]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let before = snapshot(&n.path("member"));

    // Over the byte limit, by flag.
    let big = n.skill("big", 4000);
    let out = n.add(&big, &["--member-max-bytes", "3000"], &[]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let text = stderr(&out);
    assert!(
        text.starts_with("Error: the member store is full: with big it would hold ")
            && text.contains(" bytes, and the limit is 3000 (--member-max-bytes or STRATUM_SKILLS_MEMBER_MAX_BYTES); it holds ")
            && text.contains(" bytes in 1 skill(s) now; nothing was added; `stratum-skills remove <name>` makes room"),
        "{text}"
    );
    assert_eq!(stdout(&out), "", "nothing is reported as added");
    assert_eq!(snapshot(&n.path("member")), before);

    // Over the byte limit, by variable.
    let out = n.add(&big, &[], &[(MAX_BYTES, "3000")]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    // Over the skill limit, by flag and by variable.
    let out = n.add(&big, &["--member-max-skills", "1"], &[]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("big would be skill 2 of at most 1 (--member-max-skills or STRATUM_SKILLS_MEMBER_MAX_SKILLS)"),
        "{}",
        stderr(&out)
    );
    let out = n.add(&big, &[], &[(MAX_SKILLS, "1")]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert_eq!(snapshot(&n.path("member")), before);
    assert_eq!(n.member_names(), ["first"]);

    // The flag is used and the variable is not read.
    let out = n.add(
        &big,
        &["--member-max-bytes", "1000000", "--member-max-skills", "2"],
        &[(MAX_BYTES, "1"), (MAX_SKILLS, "nonsense")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(n.member_names(), ["big", "first"]);
}

#[test]
fn s9_the_default_limits_are_256_skills_and_256_mebibytes() {
    let n = Node::new();
    // 255 entries already in the index: the next skill is the 256th and
    // fits, and the one after it does not.
    fs::create_dir_all(n.path("member/sha256")).expect("mkdir");
    let entries: Vec<serde_json::Value> = (0..255)
        .map(|i| {
            serde_json::json!({
                "name": format!("filler-{i:03}"), "digest": "sha256:00",
                "provenance": "member:filler", "origin": "member", "class": "member",
                "tier0": false, "description": "d", "commands": [], "sidecars": [],
                "mcp": [], "credentials": [], "egress_hosts": [], "skill_md_bytes": 1
            })
        })
        .collect();
    fs::write(
        n.path("member/index.json"),
        serde_json::json!({"version": 1, "skills": entries}).to_string(),
    )
    .expect("write");
    let out = n.add(&n.skill("the-256th", 10), &[], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let out = n.add(&n.skill("the-257th", 10), &[], &[]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("the-257th would be skill 257 of at most 256"),
        "{}",
        stderr(&out)
    );

    // Bytes: a sparse file makes a tree look 256 MiB long without using
    // the disk. One byte under the limit leaves room for nothing real.
    let m = Node::new();
    fs::create_dir_all(m.path("member/sha256/stray.tmp")).expect("mkdir");
    let sparse = fs::File::create(m.path("member/sha256/stray.tmp/blob")).expect("create");
    sparse.set_len(256 * 1024 * 1024 - 1).expect("set_len");
    let out = m.add(&m.skill("small", 10), &[], &[]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("and the limit is 268435456 ("),
        "{}",
        stderr(&out)
    );
    sparse.set_len(1024).expect("set_len");
    let out = m.add(&m.skill("small", 10), &[], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn s9_a_limit_that_is_not_a_number_is_an_error_and_never_the_default() {
    let n = Node::new();
    let dir = n.skill("notes", 10);
    for var in [MAX_BYTES, MAX_SKILLS] {
        for bad in ["lots", "-1", "1e6", "10MiB"] {
            let out = n.add(&dir, &[], &[(var, bad)]);
            assert_eq!(out.status.code(), Some(1), "{var}={bad}: {}", stderr(&out));
            assert!(
                stderr(&out).contains(&format!("{var} is {bad:?}, which is not a whole number")),
                "{}",
                stderr(&out)
            );
        }
    }
    let out = n.add(&dir, &["--member-max-bytes", "lots"], &[]);
    assert_eq!(out.status.code(), Some(2), "a bad flag is a usage error");
    assert!(
        n.member_names().is_empty(),
        "nothing was added by any of them"
    );

    // An empty variable is an unset one, as for the store's own variable.
    let out = n.add(&dir, &[], &[(MAX_BYTES, ""), (MAX_SKILLS, "")]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn s9_any_other_refusal_still_exits_1() {
    let n = Node::new();
    let empty = n.path("work/empty");
    fs::create_dir_all(&empty).expect("mkdir");
    let out = n.add(&empty.to_string_lossy(), &[], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).starts_with("Error: empty: no SKILL.md under "));

    let out = n.add(&n.skill("alpha", 10), &[], &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "a reviewed name: {}",
        stderr(&out)
    );

    let out = run(&["add", &n.skill("notes", 10)], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "Error: no member store: give --member-store or set STRATUM_SKILLS_MEMBER_STORE\n"
    );
}

/// The Markdown `check` printed for this reviewed store before member
/// stores existed.
const CHECK_BEFORE: &str = "# Skill check\n\n1 of 2 skills available.\n\n\
## Sidecars\n\n| name | ok | detail |\n|---|---|---|\n\n\
## MCP servers\n\n| name | ok | detail |\n|---|---|---|\n\n\
## Credentials\n\n| name | ok | detail |\n|---|---|---|\n\n\
## Commands\n\n| name | ok | detail |\n|---|---|---|\n\
| stratum-test-absent-tool | **no** | not on PATH |\n\n\
## Skills\n\n| skill | tier 0 | available | missing |\n|---|---|---|---|\n\
| beta |  | **no** | command stratum-test-absent-tool: not on PATH |\n\
| alpha | yes | yes |  |\n";

/// S6, from the outside, using only flags that existed before: this test
/// passes unchanged against the commit this work started from.
#[test]
fn s6_check_and_project_with_no_member_store_print_and_write_what_they_did() {
    let n = Node::new();
    let (reviewed, sidecars, mcp) = (n.arg("reviewed"), n.arg("no-sidecars"), n.arg("mcp.json"));
    let json = n.arg("check.json");
    let out = run(
        &[
            "check",
            "--store",
            &reviewed,
            "--sidecars",
            &sidecars,
            "--mcp",
            &mcp,
            "--json",
            &json,
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stdout(&out), CHECK_BEFORE);
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&json).expect("read")).expect("json");
    let keys = |v: &serde_json::Value| -> Vec<String> {
        v.as_object().expect("object").keys().cloned().collect()
    };
    assert_eq!(
        keys(&report),
        ["commands", "credentials", "mcp", "sidecars", "skills"]
    );
    for skill in report["skills"].as_array().expect("skills") {
        assert_eq!(
            keys(skill),
            ["available", "digest", "missing", "name", "tier0"]
        );
    }

    let (home, state, projection) = (
        n.arg("home"),
        n.arg("ledger.json"),
        n.arg("projection.json"),
    );
    let out = run(
        &[
            "project",
            "--home",
            &home,
            "--mcp",
            &mcp,
            "--store",
            &reviewed,
            "--sidecars",
            &sidecars,
            "--state",
            &state,
            "--report",
            &projection,
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "projected 0 MCP servers; tier 0 linked: alpha; unavailable: none; retired copies: 0; features omitted: 0\n"
    );
    assert_eq!(
        fs::read_to_string(n.path("home/.claude/CLAUDE.md")).expect("read"),
        "<!-- stratum:skills:begin -->\n## Skills in this workspace\n\n\
         1 skills are pinned here (alpha). 1 more are approved for this node: find them with \
         the `skills_search` tool and load one with `skills_load` before following it. \
         `skills_list` shows which work in this workspace and why others do not.\n\
         <!-- stratum:skills:end -->\n"
    );
    let projection: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&projection).expect("read")).expect("json");
    assert_eq!(
        keys(&projection),
        [
            "clashes",
            "features",
            "notes",
            "refused",
            "registry_sha256",
            "schema"
        ]
    );
    assert_eq!(projection["notes"], serde_json::json!([]));
    for dir in [
        ".claude/skills",
        ".codex/skills",
        ".gemini/skills",
        ".config/opencode/skill",
    ] {
        let names: Vec<String> = fs::read_dir(n.path("home").join(dir))
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["alpha"], "{dir}");
    }
}

/// The variable alone, with no flag, reaches `check` and `project` (the
/// attach script passes neither of them `--member-store`).
#[test]
fn the_member_store_variable_reaches_check_and_project() {
    let n = Node::new();
    let added = n.add(&n.skill("notes", 10), &[], &[]);
    assert_eq!(added.status.code(), Some(0), "{}", stderr(&added));
    let member = n.arg("member");
    let (reviewed, sidecars, mcp) = (n.arg("reviewed"), n.arg("no-sidecars"), n.arg("mcp.json"));

    let out = run(
        &[
            "check",
            "--store",
            &reviewed,
            "--sidecars",
            &sidecars,
            "--mcp",
            &mcp,
        ],
        &[(MEMBER_STORE, &member)],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("| notes | member |  | yes |  |\n"),
        "{}",
        stdout(&out)
    );

    let profile = n.arg("profile.toml");
    fs::write(
        &profile,
        "schema = \"stratum-profile/1\"\n\n[skills]\nmember = \"link\"\n",
    )
    .expect("write");
    let (home, state) = (n.arg("home"), n.arg("ledger.json"));
    let out = run(
        &[
            "project",
            "--home",
            &home,
            "--mcp",
            &mcp,
            "--store",
            &reviewed,
            "--sidecars",
            &sidecars,
            "--state",
            &state,
            "--profile",
            &profile,
        ],
        &[(MEMBER_STORE, &member)],
    );
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(
        stdout(&out),
        "projected 0 MCP servers; tier 0 linked: alpha; unavailable: none; retired copies: 0; features omitted: 0\n\
         member-made, unreviewed skills linked: notes; unavailable: none\n"
    );
    assert_eq!(
        fs::read_link(n.path("home/.claude/skills/notes")).expect("link"),
        n.path("member/notes")
    );
}

// ---- tool-filter (contract cases MR2, MR4, MR5, MR6) ----------------------

/// A stand-in MCP server: appends every line it receives to the file named
/// by its first argument, answers `initialize`, `tools/list` (three tools)
/// and `tools/call`, and exits 7 when its input ends.
const FAKE_SERVER: &str = r#"log="$1"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"capabilities":{}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"look"},{"name":"save"},{"name":"brand_new"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ran"}]}}\n' "$id" ;;
  esac
done
exit 7
"#;

const TOOL_GROUPS: &str = "schema = \"stratum-tool-groups/1\"\n\n\
    [group.read]\ntools = [\"look\"]\n\n[group.write]\ntools = [\"save\"]\n";

struct Filtered {
    tmp: tempfile::TempDir,
}

impl Filtered {
    fn new(groups: &str) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("groups.toml"), groups).expect("groups");
        fs::write(tmp.path().join("server.sh"), FAKE_SERVER).expect("server");
        Self { tmp }
    }

    fn path(&self, name: &str) -> String {
        self.tmp.path().join(name).to_string_lossy().into_owned()
    }

    /// Runs `tool-filter` with `flags`, then the stand-in server after
    /// `--`, feeding it `input` and closing its input.
    fn run(&self, flags: &[&str], env: &[(&str, &str)], input: &str) -> Output {
        use std::io::Write as _;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stratum-skills"));
        cmd.args(["tool-filter", "--tools", &self.path("groups.toml")])
            .args(flags)
            .args(["--", "sh", &self.path("server.sh"), &self.path("seen.log")])
            .env_remove("RUST_BACKTRACE")
            .env_remove("RUST_LIB_BACKTRACE")
            .env_remove("STRATUM_TEST_FILTER_NEEDS")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (key, value) in env {
            cmd.env(key, value);
        }
        let mut child = cmd.spawn().expect("run stratum-skills tool-filter");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write the input");
        child.wait_with_output().expect("wait")
    }

    /// What the stand-in server received.
    fn seen(&self) -> String {
        fs::read_to_string(self.path("seen.log")).unwrap_or_default()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// MR2, MR5, MR6, through the real binary and a real child process.
#[test]
fn tool_filter_hides_and_refuses_what_is_not_granted_and_ends_as_the_server_does() {
    let node = Filtered::new(TOOL_GROUPS);
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"save","arguments":{}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"look","arguments":{}}}"#,
        "\n",
        "this is not json\n",
    );
    let out = node.run(&["--grant", "read"], &[], input);
    assert_eq!(
        out.status.code(),
        Some(7),
        "the server's own exit status, once our input ended: {}",
        text(&out.stderr)
    );
    let answers: Vec<serde_json::Value> = text(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("a JSON line"))
        .collect();
    let by_id = |id: u64| {
        answers
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("no answer to {id}: {answers:?}"))
    };
    assert_eq!(
        by_id(2)["result"]["tools"],
        serde_json::json!([{"name": "look"}]),
        "the listing holds the granted tool alone"
    );
    assert_eq!(by_id(3)["result"]["isError"], true, "the refusal");
    assert!(
        by_id(3)["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|t| t.contains("`save`") && t.contains("`write`")),
        "{:?}",
        by_id(3)
    );
    assert_eq!(by_id(4)["result"]["content"][0]["text"], "ran");
    assert!(
        answers.iter().any(|a| a["error"]["code"] == -32700),
        "the line that is not JSON is answered: {answers:?}"
    );

    let seen = node.seen();
    assert!(
        !seen.contains("save") && !seen.contains("not json"),
        "the refused call and the bad line never reached the server:\n{seen}"
    );
    assert_eq!(
        seen.lines().count(),
        3,
        "initialize, the listing, one call:\n{seen}"
    );
    assert!(seen.contains(r#""name":"look""#), "{seen}");

    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("no group names") && stderr.contains("brand_new"),
        "the unlisted tool is named: {stderr}"
    );
}

/// MR4: nothing is started on a bad grant, a bad file or a missing variable.
#[test]
fn tool_filter_refuses_to_start_the_server_on_a_bad_grant_file_or_environment() {
    let node = Filtered::new(TOOL_GROUPS);
    let out = node.run(&["--grant", "raed"], &[], "");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("names no group"),
        "{}",
        text(&out.stderr)
    );

    let out = node.run(
        &["--grant", "read", "--need-env", "STRATUM_TEST_FILTER_NEEDS"],
        &[],
        "",
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("STRATUM_TEST_FILTER_NEEDS"),
        "{}",
        text(&out.stderr)
    );
    let out = node.run(
        &["--grant", "read", "--need-env", "STRATUM_TEST_FILTER_NEEDS"],
        &[("STRATUM_TEST_FILTER_NEEDS", "")],
        "",
    );
    assert_eq!(out.status.code(), Some(1), "an empty value is not a value");

    let bad = Filtered::new(&TOOL_GROUPS.replace("\"save\"", "\"look\""));
    let out = bad.run(&["--grant", "read"], &[], "");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("in group"),
        "{}",
        text(&out.stderr)
    );

    for n in [&node, &bad] {
        assert_eq!(n.seen(), "", "the server was never started");
    }

    // With the variable set, the server starts and ends as usual.
    let out = node.run(
        &["--grant", "read", "--need-env", "STRATUM_TEST_FILTER_NEEDS"],
        &[("STRATUM_TEST_FILTER_NEEDS", "/somewhere")],
        "",
    );
    assert_eq!(out.status.code(), Some(7), "{}", text(&out.stderr));
}

/// MR5: `--audit` and `--check`.
#[test]
fn tool_filter_audit_compares_the_server_with_the_file_and_check_reads_the_file_alone() {
    let node = Filtered::new(TOOL_GROUPS);
    let out = node.run(&["--audit"], &[], "");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.contains("offers 3 tool(s)") && stdout.contains("lists 2"),
        "{stdout}"
    );
    assert!(
        stdout.contains("offered and in no group: brand_new"),
        "{stdout}"
    );
    assert!(!stdout.contains("listed and not offered"), "{stdout}");

    let exact = Filtered::new(
        &TOOL_GROUPS.replace("tools = [\"save\"]", "tools = [\"save\", \"brand_new\"]"),
    );
    let out = exact.run(&["--audit"], &[], "");
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("tool groups match the server"));

    let more = Filtered::new(&TOOL_GROUPS.replace(
        "tools = [\"save\"]",
        "tools = [\"save\", \"brand_new\", \"gone\"]",
    ));
    let out = more.run(&["--audit"], &[], "");
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("listed and not offered: gone"));

    let fresh = Filtered::new(TOOL_GROUPS);
    let out = run(
        &[
            "tool-filter",
            "--tools",
            &fresh.path("groups.toml"),
            "--grant",
            "read",
            "--check",
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        stdout.starts_with("tool groups ok: 2 group(s), 2 tool(s), sha256 ")
            && stdout.trim_end().ends_with("granted: read (1 tool(s))"),
        "{stdout}"
    );
    assert_eq!(fresh.seen(), "", "`--check` starts nothing");
}

#[test]
fn a_native_port_replaces_the_whole_tree_and_its_requirements() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["base", "native"] {
        fs::create_dir_all(root.join(name).join("demo")).unwrap();
        fs::write(
            root.join(name).join("catalogue.toml"),
            format!(
                "[[skill]]\nname='demo'\naction='keep'\nclass='toolchain'\ncommands=['{name}']\n"
            ),
        )
        .unwrap();
        fs::write(
            root.join(name).join("demo/SKILL.md"),
            format!("---\nname: demo\n---\n{name} instructions"),
        )
        .unwrap();
    }
    fs::write(root.join("base/demo/legacy.sh"), "obsolete").unwrap();
    let build = || {
        Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
            .current_dir(root)
            .args([
                "build",
                "--source",
                "base",
                "--catalogue",
                "base/catalogue.toml",
                "--overlay",
                "native",
                "--out",
                "store",
            ])
            .output()
            .unwrap()
    };
    let result = build();
    assert!(result.status.success(), "{result:?}");
    let text = fs::read_to_string(root.join("store/demo/SKILL.md")).unwrap();
    assert!(
        text.contains("native instructions") && text.contains("requires_tools: [\"native\"]"),
        "{text}"
    );
    assert!(
        !root.join("store/demo/legacy.sh").exists(),
        "legacy files mixed into port"
    );
    fs::remove_file(root.join("native/demo/SKILL.md")).unwrap();
    assert!(!build().status.success(), "missing port silently fell back");
    fs::write(
        root.join("native/catalogue.toml"),
        "[[skill]]\nname='unknown'\naction='keep'\nclass='prompt'",
    )
    .unwrap();
    assert!(
        stderr(&build()).contains("existing carried skill"),
        "unknown entry accepted"
    );
}

#[test]
fn bound_store_preserves_base_and_rejects_conflicting_or_incomplete_inputs() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = "ab".repeat(16);
    let server = format!("pod-{id}");
    let base = "schema='stratum-profile/1'\n[[feature]]\nname='existing'\n";
    let entry = format!(
        "[[skill]]\nname='notes'\nclass='sidecar'\naction='keep'\ntier0=true\nmcp=['{server}']\n"
    );
    let profile = format!("schema='stratum-profile/1'\n[[feature]]\nname='notes'\n[feature.mcp.{server}]\ncommand='/usr/local/bin/stratum-ws-bridge'\nargs=['stdio','--socket','/run/member-apps/{server}.sock']\n");
    for dir in ["base/local", "native/local", "bound/skills/notes"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("SKILL.md"), dir).unwrap();
    }
    for dir in ["base", "native"] {
        fs::write(
            root.join(dir).join("catalogue.toml"),
            "[[skill]]\nname='local'\naction='keep'\nclass='prompt'\n",
        )
        .unwrap();
    }
    let write = |path: &str, contents: &str| fs::write(root.join(path), contents).unwrap();
    write("base/profile.toml", base);
    write("bound/catalogue.toml", &entry);
    write("bound/profile.toml", &profile);
    let build = |out: &str| {
        Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
            .current_dir(root)
            .args([
                "build",
                "--source",
                "base",
                "--catalogue",
                "base/catalogue.toml",
                "--overlay",
                "native",
                "--bindings",
                "bound",
                "--base-profile",
                "base/profile.toml",
                "--out",
                out,
            ])
            .output()
            .unwrap()
    };
    check_tool_projection(root, &server, build);
    check_named_requirements(root, &server, build);
    let output = build("store");
    assert!(output.status.success(), "{output:?}");
    let text = fs::read_to_string(root.join("store/local/SKILL.md")).unwrap();
    assert!(text.contains(&server) && !text.contains("app:notes"));
    assert_eq!(
        fs::metadata(root.join("store"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let combined = fs::read_to_string(root.join("store/profile.toml")).unwrap();
    assert!(combined.starts_with(base) && combined.contains(&server));
    assert!(fs::read_to_string(root.join("store/local/SKILL.md"))
        .unwrap()
        .contains("native/local"));
    assert!(fs::read_to_string(root.join("store/notes/SKILL.md"))
        .unwrap()
        .contains(&server));
    assert!(!build("store").status.success());
    write(
        "bound/profile.toml",
        &profile.replace("/run/member-apps", "/run/sidecars"),
    );
    assert!(!build("wrong-path").status.success());
    write("bound/profile.toml", &profile);
    write("bound/catalogue.toml", &entry.replace("notes", "local"));
    assert!(!build("duplicate-skill").status.success());
    write(
        "bound/catalogue.toml",
        &format!("{entry}{}", entry.replace("notes", "other")),
    );
    assert!(!build("duplicate-id").status.success());
    write("bound/catalogue.toml", &entry);
    write("base/profile.toml", &base.replace("existing", "notes"));
    assert!(!build("duplicate-feature").status.success());
    write("base/profile.toml", base);
    fs::remove_file(root.join("bound/skills/notes/SKILL.md")).unwrap();
    assert!(!build("missing").status.success());
    assert!(!root.join("missing/index.json").exists());
}

fn check_tool_projection(root: &Path, server: &str, build: impl Fn(&str) -> Output) {
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let catalogue = root.join("native/catalogue.toml");
    let spec = "[[skill]]\nname='local'\naction='keep'\nclass='sidecar'\ntier0=true\nmcp=['app:notes/read','app:notes/search']\n";
    fs::write(&catalogue, spec.replace("/search", "/../bad")).expect("write bad catalogue");
    assert!(!build("bad-tool").status.success(), "invalid tool accepted");
    fs::write(&catalogue, spec).expect("write catalogue");
    let output = build("tools");
    assert!(output.status.success(), "{output:?}");
    fs::create_dir(root.join("home")).expect("create home");
    fs::write(root.join("empty.json"), r#"{"mcpServers":{}}"#).expect("write registry");
    let socket = UnixListener::bind(root.join(format!("{server}.sock"))).expect("bind bridge");
    socket.set_nonblocking(true).expect("set nonblocking");
    for ready in [false, true, false] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
            .current_dir(root)
            .args(["project", "--home"])
            .arg(root.join("home"))
            .arg("--store")
            .arg(root.join("tools"))
            .args([
                "--profile",
                "tools/profile.toml",
                "--mcp",
                "empty.json",
                "--member-apps",
                ".",
                "--state",
                "state.json",
            ])
            .spawn()
            .expect("run projection");
        let mut peer = loop {
            match socket.accept() {
                Ok((stream, _)) => break BufReader::new(stream),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        child.try_wait().expect("poll child").is_none(),
                        "project exited before tools/list"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => panic!("{e}"),
            }
        };
        let mut line = String::new();
        peer.read_line(&mut line).expect("read init");
        writeln!(
            peer.get_mut(),
            "{}",
            json!({"id":1,"result":{"serverInfo":{"name":"stratum-app"}}})
        )
        .expect("write init");
        peer.read_line(&mut line).expect("read notification");
        peer.read_line(&mut line).expect("read request");
        let tools = if ready {
            json!([{"name":"read"},{"name":"search"}])
        } else {
            json!([{"name":"read"}])
        };
        writeln!(
            peer.get_mut(),
            "{}",
            json!({"id":2,"result":{"tools":tools,"_meta":{"installation":&server[4..]}}})
        )
        .expect("write tools");
        assert!(
            child.wait().expect("wait for projection").success(),
            "projection failed"
        );
        assert!(
            root.join("home/.codex/skills/notes").is_symlink(),
            "package hidden"
        );
        assert_eq!(
            root.join("home/.codex/skills/local").is_symlink(),
            ready,
            "incorrect tool readiness"
        );
    }
}

fn check_named_requirements(
    root: &std::path::Path,
    server: &str,
    build: impl Fn(&str) -> std::process::Output,
) {
    let write = |path: &str, contents: &str| {
        fs::write(root.join(path), contents).expect("write native catalogue");
    };
    let native = "[[skill]]\nname='local'\naction='keep'\nclass='sidecar'\nmcp=['app:notes']\n";
    write(
        "native/catalogue.toml",
        &native.replace("app:notes", "app:../invalid"),
    );
    assert!(
        !build("invalid").status.success(),
        "unexpected build status for application requirement"
    );
    write(
        "native/catalogue.toml",
        &native.replace("app:notes", server),
    );
    assert!(
        !build("raw").status.success(),
        "unexpected build status for application requirement"
    );
    write(
        "native/catalogue.toml",
        &native.replace("app:notes", "app:absent"),
    );
    assert!(
        build("unbound").status.success(),
        "unexpected build status for application requirement"
    );
    assert!(
        fs::read_to_string(root.join("unbound/local/SKILL.md"))
            .expect("read unbound skill")
            .contains("app:absent"),
        "missing requirement was lost"
    );
    write(
        "registry.json",
        r#"{"mcpServers":{"app:absent":{"command":"true"}}}"#,
    );
    let checked = Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
        .current_dir(root)
        .args([
            "check",
            "--store",
            "unbound",
            "--mcp",
            "registry.json",
            "--sidecars",
            "none",
        ])
        .output()
        .expect("check unresolved application");
    assert!(
        checked.status.success() && stdout(&checked).contains("application absent is not bound"),
        "{checked:?}"
    );
    write("native/catalogue.toml", native);
    let standalone = Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
        .current_dir(root)
        .args([
            "build",
            "--strict",
            "--source",
            "native",
            "--catalogue",
            "native/catalogue.toml",
            "--bindings",
            "bound",
            "--base-profile",
            "base/profile.toml",
            "--out",
            "standalone",
        ])
        .output()
        .expect("build native catalogue without overlay");
    assert!(standalone.status.success(), "{standalone:?}");
    let skill =
        fs::read_to_string(root.join("standalone/local/SKILL.md")).expect("standalone workflow");
    assert!(
        skill.contains(server) && !skill.contains("app:notes"),
        "standalone binding missing"
    );
}

#[test]
fn overlay_slots_never_ship_legacy_content_even_with_a_matching_source() {
    let tmp = tempfile::tempdir().expect("tmp");
    let root = tmp.path();
    for (dir, action) in [("old", "overlay"), ("new", "keep")] {
        let path = root.join(dir);
        fs::create_dir_all(path.join("mail")).expect("directory");
        fs::write(path.join("mail/SKILL.md"), format!("{dir} procedure")).expect("procedure");
        fs::write(
            path.join("catalogue.toml"),
            format!("[[skill]]\nname='mail'\naction='{action}'\nclass='sidecar'\n"),
        )
        .expect("catalogue");
    }
    let build = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stratum-skills"))
            .current_dir(root)
            .args([
                "build",
                "--source",
                "old",
                "--catalogue",
                "old/catalogue.toml",
                "--strict",
                "--out",
            ])
            .args(args)
            .output()
            .expect("build")
    };
    let plain = build(&["plain"]);
    assert!(plain.status.success(), "{plain:?}");
    assert!(!root.join("plain/mail").exists(), "legacy source leaked");
    let index: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("plain/index.json")).expect("index"))
            .expect("json");
    assert_eq!(index["skills"], serde_json::json!([]));
    let replaced = build(&["combined", "--overlay", "new"]);
    assert!(replaced.status.success(), "{replaced:?}");
    let skill = fs::read_to_string(root.join("combined/mail/SKILL.md")).expect("skill");
    assert!(
        skill.contains("new procedure") && !skill.contains("old procedure"),
        "{skill}"
    );
    fs::remove_file(root.join("new/mail/SKILL.md")).expect("remove replacement");
    assert!(
        !build(&["broken", "--overlay", "new"]).status.success(),
        "fell back after missing replacement"
    );
}

#[test]
fn shipped_workhorse_does_not_project_a_mail_gateway_or_its_token() {
    let registry = include_str!("../../../deploy/workhorse/mcp.json");
    let catalogue = include_str!("../../../deploy/skills/catalogue.toml");
    let entries: toml::Value = toml::from_str(catalogue).expect("catalogue");
    let mail = entries["skill"]
        .as_array()
        .expect("skills")
        .iter()
        .find(|e| e["name"].as_str() == Some("email-search"))
        .expect("mail overlay slot");
    assert_eq!(mail["action"].as_str(), Some("overlay"));
    for input in [registry, catalogue] {
        for old in [
            "AGENTBOX_EMAIL_GATEWAY_TOKEN",
            "email-mcp-gateway",
            "email-gateway",
        ] {
            assert!(!input.contains(old), "base mail route still mentions {old}");
        }
    }
}
