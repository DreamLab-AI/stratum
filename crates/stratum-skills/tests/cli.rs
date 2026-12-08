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
