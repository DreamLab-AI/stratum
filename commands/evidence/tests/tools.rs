//! Disposable member projects. No network, credentials, shared Git config or real benchmarks.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
const PLAN: &str = env!("CARGO_BIN_EXE_stratum-plan");
const RUN: &str = env!("CARGO_BIN_EXE_stratum-experiment");
fn call(dir: &Path, bin: &str, args: &[&str], ok: bool) -> Output {
    let result = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert_eq!(
        result.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result
}
fn json(out: Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap()
}
fn plan(dir: &Path) {
    call(
        dir,
        PLAN,
        &[
            "init",
            "Member project",
            "--stack",
            "Rust",
            "--description",
            "Test",
        ],
        true,
    );
}
#[test]
fn draft_all_kinds_and_protect_user_files() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("AGENTS.md"), "original").unwrap();
    plan(d);
    call(
        d,
        PLAN,
        &["init", "other", "--stack", "x", "--description", "y"],
        false,
    );
    call(d, PLAN, &["new", "sprint", "A"], true);
    call(
        d,
        PLAN,
        &["new", "prd", "Project: \"quoted\"", "--sprint", "S-01"],
        true,
    );
    call(
        d,
        PLAN,
        &["new", "spec", "Bad parent", "--parent", "PRD-002"],
        false,
    );
    call(d, PLAN, &["new", "spec", "B", "--parent", "PRD-001"], true);
    for kind in [
        "task",
        "guardrails",
        "adr",
        "prompt-strategy",
        "agent-orchestration",
    ] {
        call(d, PLAN, &["new", kind, "C", "--parent", "SPEC-001"], true);
    }
    call(d, PLAN, &["new", "model-selection", "D"], false);
    call(
        d,
        PLAN,
        &[
            "new",
            "model-selection",
            "D",
            "--review-trigger",
            "next release",
        ],
        true,
    );
    assert_eq!(json(call(d, PLAN, &["check"], true))["documents"], 9);
    call(d, PLAN, &["check", "--strict"], false);
    assert_eq!(fs::read_to_string(d.join("AGENTS.md")).unwrap(), "original");
    assert!(!d.join(".git").exists());
    let root = d.join("docs/planning");
    let _: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(root.join("evals/suite.yaml")).unwrap())
            .unwrap();
    let adr = fs::read_to_string(root.join("adr/ADR-004.md")).unwrap();
    assert!(adr.contains("## Decision drivers"));
    fs::write(root.join("adr/ADR-004-copy.md"), adr).unwrap();
    let failure = call(d, PLAN, &["check"], false);
    assert!(String::from_utf8_lossy(&failure.stderr).contains("duplicate"));
}
#[test]
fn verify_chain_then_break_it() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    plan(d);
    let write = |id: &str, refs: &str, body: &str| {
        fs::write(d.join(format!("docs/planning/specs/{id}.md")),format!("---\nid: {id}\ntitle: Test\nstatus: complete\ndate: 2026-01-01\n{refs}\n---\n{body}\n")).unwrap();
    };
    write(
        "PRD-001",
        "children: [SPEC-001]",
        "When asked, the client shall report the count.",
    );
    write(
        "SPEC-001",
        "parent: PRD-001\ntasks: [TASK-001, TASK-002]",
        "## Acceptance criteria\nExact count",
    );
    let task = |id: &str, deps: &str| {
        write(
            id,
            &format!("spec: SPEC-001\ndepends_on: [{deps}]"),
            "## Definition of done\nTested",
        )
    };
    task("TASK-001", "TASK-002");
    task("TASK-002", "");
    assert_eq!(
        json(call(d, PLAN, &["check", "--strict"], true))["task_order"],
        serde_json::json!(["TASK-002", "TASK-001"])
    );
    task("TASK-002", "TASK-001");
    assert!(String::from_utf8_lossy(&call(d, PLAN, &["check"], false).stderr).contains("cycle"));
    task("TASK-002", "TASK-003");
    assert!(
        String::from_utf8_lossy(&call(d, PLAN, &["check"], false).stderr)
            .contains("missing TASK-003")
    );
    task("TASK-002", "");
    write(
        "SPEC-001",
        "parent: PRD-001",
        "## Acceptance criteria\n<!-- DRAFT -->",
    );
    call(d, PLAN, &["check"], false);
}

/// Front matter that is long, or that repeats itself, is refused before it is parsed.
#[test]
fn front_matter_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    plan(d);
    let file = d.join("docs/planning/sprints/S-01.md");
    let head = "id: S-01\ntitle: T\nstatus: planning\nstart: 2026-01-01\nend: 2026-01-31\n";
    let check = |extra: &str, body: &str, refused: Option<&str>| {
        let front = format!("{head}{extra}");
        fs::write(&file, format!("---\n{front}\n---\n{body}")).unwrap();
        let started = std::time::Instant::now();
        let out = call(d, PLAN, &["check"], refused.is_none());
        // Without the limits, the hostile file below takes over a minute in a debug build.
        assert!(started.elapsed().as_secs() < 20, "{extra:.40}");
        let error = String::from_utf8_lossy(&out.stderr);
        if let Some(reason) = refused {
            assert_eq!(out.status.code(), Some(1));
            assert!(error.contains("S-01.md: front matter has "), "{error}");
            assert!(error.contains(reason), "{error}");
            let new = call(d, PLAN, &["new", "prd", "T"], false);
            assert!(String::from_utf8_lossy(&new.stderr).contains(reason));
        }
    };
    const LIMIT: usize = 16 * 1024;
    let filled = |size: usize| format!("note: {}", "x".repeat(size - head.len() - 6));
    check(&filled(LIMIT - 1), "Body", None);
    check(&filled(LIMIT), "Body", None);
    let reason = "16385 bytes, over the limit of 16384";
    check(&filled(LIMIT + 1), "Body", Some(reason));
    // The body does not count.
    check("note: x", &"Body\n".repeat(LIMIT), None);

    let aliased = |name: &str| {
        format!("an anchor `&{name}` and its alias `*{name}`; write the value out in each place")
    };
    check("a: &a [x]\nb: *a", "Body", Some(&aliased("a")));
    // An anchor alone is accepted, and so are other names, words and globs with an asterisk.
    let words = "*must* *should* ".repeat(6);
    check(&format!("a: &x y\nnote: \"{words} &x\""), "Body", None);
    let inside = "a*x 2**x src/*x *.rs ".repeat(50);
    check(&format!("a: &x y\nnote: \"{inside}\""), "Body", None);

    // Three kilobytes that took nine seconds and over three gigabytes in a release build.
    let hostile = format!(
        "a: &a [{}x]\nb: &b [{}x]\nc: [{}x]",
        "x,".repeat(600),
        "*a,".repeat(300),
        "*b,".repeat(300)
    );
    check(&hostile, "Body", Some(&aliased("a")));
    let tower = "b: &b [*a,*a,*a]\nc: &c [*b,*b]\nd: &d [*c,*c]\ne: &e [*d,*d]\nf: [*e]";
    let tower = format!("a: &a [{}x]\n{tower}", "x,".repeat(8000));
    check(&tower, "Body", Some(&aliased("a")));
    // Each alias beside its own anchor doubles the value: ten make 1,024 copies.
    let around = |inner: String| {
        ('b'..='j').fold(format!("&a [{inner}]"), |value, name| {
            let last = char::from(name as u8 - 1);
            format!("&{name} [{value}, *{last}]")
        })
    };
    let room = LIMIT - head.len() - around(String::new()).len() - "z: [, *j]".len();
    let nested = format!("z: [{}, *j]", around(vec!["{a}"; room / 4].join(",")));
    assert!((LIMIT - 4..=LIMIT).contains(&(head.len() + nested.len())));
    check(&nested, "Body", Some(&aliased("a")));

    // The slowest shape that passes both limits is refused for its nesting.
    let deep = format!("a: {}", "[".repeat(LIMIT - head.len() - 3));
    fs::write(&file, format!("---\n{head}{deep}\n---\nBody")).unwrap();
    let out = call(d, PLAN, &["check"], false);
    assert!(String::from_utf8_lossy(&out.stderr).contains("recursion limit exceeded"));
}

/// `new` writes no file that `check` would then refuse.
#[test]
fn a_draft_over_the_limit_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    plan(d);
    call(d, PLAN, &["new", "prd", "Short"], true);
    let out = call(d, PLAN, &["new", "prd", &"x".repeat(17_000)], false);
    assert_eq!(out.status.code(), Some(1));
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("PRD-002.md: front matter has 17"), "{error}");
    assert!(!d.join("docs/planning/specs/PRD-002.md").exists());
    call(d, PLAN, &["check"], true);
}

fn repo(d: &Path) {
    call(d, "git", &["init", "-q"], true);
    call(
        d,
        "git",
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "base",
        ],
        true,
    );
}
fn run(d: &Path, goal: &str, label: &str, ok: bool) -> Output {
    call(
        d,
        RUN,
        &[
            "run",
            "--metric",
            "time",
            "--unit",
            "ms",
            "--goal",
            goal,
            "--label",
            label,
            "--file",
            "case.json",
            "--",
            "cat",
            "case.json",
        ],
        ok,
    )
}
#[test]
fn compare_trials_without_editing_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    repo(d);
    let case = d.join("case.json");
    for (value, better) in [(10, true), (8, true), (9, false), (8, false), (12, false)] {
        fs::write(&case, format!("{{\"time\":{value}}}")).unwrap();
        let status = json(run(d, "lower", "sample", true));
        assert_eq!(status["latest"]["improved"], better);
    }
    let status = json(call(d, RUN, &["status"], true));
    assert_eq!(status["best"]["median"], 8.);
    assert_eq!(status["stopped"], "converged");
    assert_eq!(status["iterations"], 4);
    run(d, "lower", "late", false);
    assert_eq!(fs::read_to_string(case).unwrap(), "{\"time\":12}");
    assert_eq!(
        fs::read_to_string(d.join("outputs/autoresearch.jsonl"))
            .unwrap()
            .lines()
            .count(),
        6
    );
}
#[test]
fn reject_bad_metrics_changed_contract_and_late_runs() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    repo(d);
    let case = d.join("case.json");
    fs::write(&case, "{\"time\":0}").unwrap();
    run(d, "higher", "baseline", true);
    let journal = d.join("outputs/autoresearch.jsonl");
    let first = fs::read(&journal).unwrap();
    fs::write(&case, "{\"time\":null}").unwrap();
    run(d, "higher", "invalid", false);
    fs::write(&case, "{\"time\":1}").unwrap();
    run(d, "lower", "different", false);
    assert_eq!(first, fs::read(&journal).unwrap());
    assert_eq!(
        json(run(d, "higher", "improved", true))["best"]["median"],
        1.
    );
    assert_eq!(json(call(d, RUN, &["stop"], true))["stopped"], "operator");
    run(d, "higher", "late", false);
}

#[test]
fn measure_median_enforce_limit_and_refuse_input_drift() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    repo(d);
    fs::write(d.join("case.json"), "same").unwrap();
    let args = [
        "run",
        "--metric",
        "latency",
        "--unit",
        "ms",
        "--goal",
        "lower",
        "--label",
        "trial",
        "--limit",
        "1",
        "--file",
        "case.json",
        "--",
        "sh",
        "sample.sh",
    ];
    fs::write(
        d.join("sample.sh"),
        "echo changed > case.json\nprintf '{\"latency\":1}'",
    )
    .unwrap();
    let failed = call(d, RUN, &args, false);
    assert!(String::from_utf8_lossy(&failed.stderr).contains("source changed"));
    assert!(!d.join("outputs/autoresearch.jsonl").exists());
    fs::write(d.join("sample.sh"),"read x < counter || x=0\nx=$((x+1))\necho \"$x\" > counter\nprintf '{\"latency\":%s}' \"$x\"").unwrap();
    fs::write(d.join("counter"), "0\n").unwrap();
    assert_eq!(json(call(d, RUN, &args, true))["best"]["median"], 2.);
    let last = json(call(d, RUN, &args, true));
    assert_eq!(last["stopped"], "limit");
    assert_eq!(last["latest"]["median"], 5.);
    call(d, RUN, &args, false);
}

#[test]
fn concurrent_decisions_get_distinct_ids() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    plan(d);
    let jobs: Vec<_> = (0..6)
        .map(|_| {
            Command::new(PLAN)
                .args(["new", "adr", "Concurrent"])
                .current_dir(d)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut job in jobs {
        assert!(job.wait().unwrap().success());
    }
    assert_eq!(json(call(d, PLAN, &["check"], true))["documents"], 6);
}
