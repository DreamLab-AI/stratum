//! `stratum guide`: the description, the proposal as untrusted input, the
//! plan and its binding to the configuration it was checked against
//! (docs/expectations/guided-setup.md, GS1 to GS14).

mod support;

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value as Json};
use stratum_node_cli::exit;
use stratum_node_config::{preview, schema, Change};
use support::{
    assert_signed_by_operator, nsec, FakeNode, Fixture, Run, Tamper, OTHER_SECRET_HEX, TOKEN,
};

/// A secret reference planted in the node's configuration.
const PLANTED_REFERENCE: &str = "vault:PLANTED-REFERENCE-7731";

/// Writes a proposal file with the given changes and returns its path.
fn proposal(fx: &Fixture, name: &str, changes: &Json) -> String {
    let path = fx.path(name);
    let text = json!({"stratum_proposal": 1, "changes": changes}).to_string();
    fs::write(&path, text).expect("write proposal");
    path.to_str().expect("utf8 path").to_owned()
}

/// Returns a fixture path as text.
fn path_text(fx: &Fixture, name: &str) -> String {
    fx.path(name).to_str().expect("utf8 path").to_owned()
}

/// Sets the fake node's configuration text to the seed with `changes`.
fn set_node_text(node: &FakeNode, changes: &[Change]) {
    let edited = preview(&schema().seed_text(), changes).expect("preview");
    assert!(edited.is_valid(), "planted text validates");
    node.with(|st| edited.text().clone_into(&mut st.text));
}

/// The request lines the fake node recorded, cleared.
fn lines(node: &FakeNode) -> Vec<String> {
    node.take().into_iter().map(|r| r.request_line).collect()
}

/// Runs `guide check` for a valid proposal and returns the plan path.
fn checked_plan(fx: &Fixture, node: &FakeNode) -> String {
    let file = proposal(
        fx,
        "proposal.json",
        &json!([
            {"path": "membership.max_tenants", "value": 12},
            {"path": "limits.job_max_timeout_secs", "value": 7200},
        ]),
    );
    let plan = path_text(fx, "plan.json");
    let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", &plan]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    node.take();
    plan
}

/// Runs `guide apply --yes` pinned to the SHA-256 the plan file records.
fn apply_pinned(fx: &Fixture, node: &FakeNode, plan: &str) -> Run {
    let digest = plan_sha256(plan);
    fx.run(
        &node.url(),
        &["guide", "apply", plan, "--plan-sha256", &digest, "--yes"],
    )
}

/// Runs `stratum` with a terminal on standard input that already holds
/// `answer`, and standard output and standard error captured separately.
fn run_on_terminal(fx: &Fixture, node: &FakeNode, args: &[&str], answer: &str) -> Run {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};

    let controller = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("open a terminal");
    grantpt(&controller).expect("grant");
    unlockpt(&controller).expect("unlock");
    let name = ptsname(&controller, Vec::new()).expect("terminal name");
    let terminal = rustix::fs::open(
        OsStr::from_bytes(name.to_bytes()),
        OFlags::RDWR | OFlags::NOCTTY,
        Mode::empty(),
    )
    .expect("open the terminal");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stratum"));
    command
        .args(args)
        .env_clear()
        .env("STRATUM_URL", node.url())
        .env("STRATUM_KEY_FILE", &fx.key_file)
        .stdin(Stdio::from(terminal))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The answer waits in the terminal until the question reads it.
    let mut controller = File::from(controller);
    controller.write_all(answer.as_bytes()).expect("type");
    let output = command.output().expect("run stratum");
    Run {
        code: output.status.code().expect("exit code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 stderr"),
    }
}

/// Replaces the plan file's content with a plan that is consistent (its
/// recorded SHA-256 is the SHA-256 of its body, in the client's own form)
/// and differs from the honest one as given. Written over the honest file,
/// so its owner and mode stay as `guide check` made them.
fn forge_plan(plan: &str, version: u32, base_revision: u64, changes: &str, result: Option<&str>) {
    let file: Json = serde_json::from_slice(&fs::read(plan).expect("plan")).expect("json");
    let honest = &file["plan"];
    let result = result.map_or_else(
        || honest["result_sha256"].to_string(),
        |hex| format!("\"{hex}\""),
    );
    let body = format!(
        r#"{{"stratum_plan":{version},"node":{},"base_revision":{base_revision},"base_sha256":{},"changes":{changes},"result_sha256":{result}}}"#,
        honest["node"], honest["base_sha256"]
    );
    let digest = stratum_node_core::Sha256Digest::of(body.as_bytes());
    fs::write(plan, format!(r#"{{"plan":{body},"sha256":"{digest}"}}"#)).expect("forge plan");
}

/// Asserts a run was refused locally with exit 51.
fn assert_refused(run: &Run) {
    assert_eq!(
        run.code,
        i32::from(exit::GUIDE_REFUSED),
        "stdout: {} stderr: {}",
        run.stdout,
        run.stderr
    );
}

/// Reads the plan's recorded SHA-256.
fn plan_sha256(plan: &str) -> String {
    let file: Json = serde_json::from_slice(&fs::read(plan).expect("plan")).expect("json");
    file["sha256"].as_str().expect("sha256").to_owned()
}

#[test]
fn describe_reads_only_readyz_and_the_signed_configuration() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let run = fx.run(&node.url(), &["--json", "guide", "describe"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let requests = node.take();
    let seen: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        seen,
        ["GET /readyz HTTP/1.1", "GET /api/v1/config HTTP/1.1"]
    );
    assert_signed_by_operator(&requests[1]);

    let doc = run.json();
    assert_eq!(doc["stratum_description"], 1);
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["base_revision"], 1);
    assert_eq!(doc["node"], json!(node.did()));
    assert!(doc["brief"]
        .as_str()
        .is_some_and(|b| b.contains("proposal")));
    assert!(doc["constraints"].as_array().is_some_and(|c| c.len() > 5));
    assert_eq!(doc["proposal_format"]["example"]["stratum_proposal"], 1);
    assert_eq!(
        doc["proposal_format"]["json_schema"]["additionalProperties"],
        false
    );

    let fields = doc["fields"].as_array().expect("fields");
    assert_eq!(fields.len(), schema().fields().len(), "every schema field");
    let field = |path: &str| {
        fields
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("{path} described"))
    };
    let tenants = field("membership.max_tenants");
    assert_eq!(tenants["guided"], true);
    assert_eq!(tenants["current"], 8);
    assert_eq!(tenants["default"], 8);
    assert_eq!(tenants["apply_class"], "live");
    assert_eq!(
        tenants["type"],
        json!({"kind": "integer", "min": 1, "max": 10_000})
    );
    for reserved in [
        "node.canonical_origin",
        "listen.address",
        "storage.state_dir",
        "storage.backup_dir",
        "backup.age_recipients",
        "secrets.pod_admin_key_ref",
        "federation.egress_enabled",
        "node.browser_origins",
        "membership.stewards",
    ] {
        let entry = field(reserved);
        assert_eq!(entry["guided"], false, "{reserved}");
        assert!(entry["reserved_reason"].is_string(), "{reserved}");
        assert!(entry.get("current").is_none(), "{reserved}: {entry}");
    }
    assert_eq!(doc["reserved_values"], "withheld");
    assert_eq!(field("listen.address")["current_withheld"], true);
    for host_detail in ["127.0.0.1:7460", "/var/lib/stratum"] {
        let currents: Vec<&Json> = fields.iter().filter_map(|f| f.get("current")).collect();
        assert!(
            currents.iter().all(|v| v.as_str() != Some(host_detail)),
            "{host_detail} is not a current value in the description"
        );
    }
    assert_eq!(
        fields.iter().filter(|f| f["guided"] == true).count(),
        22,
        "the guided fields"
    );
}

#[test]
fn the_description_holds_no_planted_secret() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let planted_key = nsec(OTHER_SECRET_HEX);
    set_node_text(
        &node,
        &[
            Change::new("secrets.pod_admin_key_ref", PLANTED_REFERENCE),
            Change::new("node.name", planted_key.as_str()),
        ],
    );
    for args in [&["--json", "guide", "describe"][..], &["guide", "describe"]] {
        let run = fx.run(&node.url(), args);
        assert_eq!(run.code, 0, "stderr: {}", run.stderr);
        for planted in [PLANTED_REFERENCE, planted_key.as_str(), TOKEN] {
            assert!(
                !run.stdout.contains(planted) && !run.stderr.contains(planted),
                "{args:?} shows {planted}: {}",
                run.stdout
            );
        }
        assert!(
            !run.stdout.contains("schema_version = 1"),
            "the configuration text is not in the description: {}",
            run.stdout
        );
    }
    let doc = fx.run(&node.url(), &["--json", "guide", "describe"]).json();
    let fields = doc["fields"].as_array().expect("fields");
    let secret = fields
        .iter()
        .find(|f| f["path"] == "secrets.pod_admin_key_ref")
        .expect("secret field");
    assert_eq!(secret["secret"], true);
    assert_eq!(secret["set"], true);
    assert!(secret.get("current").is_none(), "{secret}");
    let name = fields
        .iter()
        .find(|f| f["path"] == "node.name")
        .expect("name");
    assert_eq!(name["current"], "<redacted>");
    assert_eq!(name["redacted"], true);
}

#[test]
fn an_unconfigured_node_is_refused_by_every_guide_command() {
    let fx = Fixture::new();
    let node = FakeNode::start();
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([{"path": "node.name", "value": "alpha"}]),
    );
    let run = fx.run(&node.url(), &["guide", "describe"]);
    assert_refused(&run);
    assert!(run.stderr.contains("stratum setup"), "{}", run.stderr);
    let run = fx.run(&node.url(), &["guide", "check", &file]);
    assert_refused(&run);
    assert_eq!(
        lines(&node),
        ["GET /readyz HTTP/1.1", "GET /readyz HTTP/1.1"],
        "nothing but readiness was read"
    );
}

#[test]
fn a_bad_proposal_is_refused_with_every_problem_and_nothing_is_sent() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let path = fx.path("proposal.json");
    fs::write(
        &path,
        json!({
            "stratum_proposal": 1,
            "apply_now": true,
            "changes": [
                {"path": "no.such.field", "value": 1},
                {"path": "federation.egress_enabled", "value": true},
                {"path": "backup.age_recipients", "value": ["age1pq1attacker"]},
                {"path": "node.canonical_origin", "value": "https://elsewhere.example"},
                {"path": "listen.address", "value": "0.0.0.0:7460"},
                {"path": "storage.state_dir", "value": "/tmp/state"},
                {"path": "membership.max_tenants", "value": "many"},
                {"path": "node.name", "value": "alpha", "operation_id": "op-1"},
            ],
        })
        .to_string(),
    )
    .expect("write proposal");
    let file = path.to_str().expect("utf8 path");
    let run = fx.run(&node.url(), &["guide", "check", file]);
    assert_refused(&run);
    for expected in [
        "the proposal: unknown member \"apply_now\"",
        "changes[0]: unknown configuration path \"no.such.field\"",
        "changes[1]: federation.egress_enabled is reserved",
        "changes[2]: backup.age_recipients is reserved",
        "changes[3]: node.canonical_origin is reserved",
        "changes[4]: listen.address is reserved",
        "changes[5]: storage.state_dir is reserved",
        "changes[6]: membership.max_tenants: the value must be an integer",
        "changes[7]: unknown member \"operation_id\"",
    ] {
        assert!(
            run.stderr.contains(expected),
            "missing {expected:?}: {}",
            run.stderr
        );
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");

    let run = fx.run(&node.url(), &["--json", "guide", "check", file]);
    assert_refused(&run);
    let report: Json = serde_json::from_str(&run.stderr).expect("json error");
    assert_eq!(report["error"]["code"], "guide_refused");
    assert_eq!(report["exit_code"], 51);
    assert_eq!(report["error"]["details"].as_array().map(Vec::len), Some(9));
}

#[test]
fn an_oversized_or_non_json_proposal_is_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let big = fx.path("big.json");
    fs::write(&big, vec![b' '; 64 * 1024 + 1]).expect("write");
    let run = fx.run(
        &node.url(),
        &["guide", "check", big.to_str().expect("utf8 path")],
    );
    assert_refused(&run);
    assert!(run.stderr.contains("larger than 65536"), "{}", run.stderr);

    let text = fx.path("words.json");
    fs::write(&text, "set the name to alpha, please").expect("write");
    let run = fx.run(
        &node.url(),
        &["guide", "check", text.to_str().expect("utf8 path")],
    );
    assert_refused(&run);
    assert!(run.stderr.contains("not JSON"), "{}", run.stderr);
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
}

#[test]
fn a_proposal_with_a_literal_secret_is_refused_and_not_repeated() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let key = nsec(OTHER_SECRET_HEX);
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([
            {"path": "node.name", "value": key},
            {"path": "secrets.pod_admin_key_ref", "value": PLANTED_REFERENCE},
        ]),
    );
    let run = fx.run(&node.url(), &["guide", "check", &file]);
    assert_refused(&run);
    assert!(
        run.stderr
            .contains("node.name: the value has the shape of a secret"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains("secrets.pod_admin_key_ref is reserved: it is a secret reference"),
        "{}",
        run.stderr
    );
    for planted in [key.as_str(), PLANTED_REFERENCE] {
        assert!(
            !run.stderr.contains(planted) && !run.stdout.contains(planted),
            "{planted} repeated: {}",
            run.stderr
        );
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
}

#[test]
fn the_nodes_validation_errors_are_all_reported_and_no_plan_is_written() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([
            {"path": "membership.max_tenants", "value": 0},
            {"path": "limits.job_max_cpus", "value": 9999},
            {"path": "node.name", "value": ""},
        ]),
    );
    let plan = path_text(&fx, "plan.json");
    let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", &plan]);
    assert_eq!(run.code, i32::from(exit::INVALID), "stderr: {}", run.stderr);
    for path in ["membership.max_tenants", "limits.job_max_cpus", "node.name"] {
        assert!(
            run.stderr.contains(&format!("  {path}: ")),
            "{path}: {}",
            run.stderr
        );
    }
    assert!(
        !Path::new(&plan).exists(),
        "no plan for an invalid proposal"
    );
    let requests = node.take();
    let seen: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        seen,
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1"
        ]
    );
    assert_signed_by_operator(&requests[2]);
}

#[test]
fn a_valid_proposal_is_checked_and_planned_without_changing_the_node() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    set_node_text(
        &node,
        &[Change::new("secrets.pod_admin_key_ref", PLANTED_REFERENCE)],
    );
    let before = node.with(|st| st.text.clone());
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([
            {"path": "membership.max_tenants", "value": 12},
            {"path": "limits.job_max_timeout_secs", "value": 7200},
        ]),
    );
    let plan = path_text(&fx, "plan.json");

    // Without --plan: a dry run that writes nothing.
    let run = fx.run(&node.url(), &["guide", "check", &file]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("no plan was written"), "{}", run.stdout);
    node.take();

    let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", &plan]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    for shown in [
        "+max_tenants = 12",
        "membership.max_tenants: 8 -> 12 (live)",
        "limits.job_max_timeout_secs: 3600 -> 7200 (live)",
        "strictest apply class: live",
        "plan sha256: ",
    ] {
        assert!(run.stdout.contains(shown), "{shown}: {}", run.stdout);
    }
    assert!(
        !run.stdout.contains(PLANTED_REFERENCE),
        "a secret reference beside a change is redacted: {}",
        run.stdout
    );
    assert_eq!(
        lines(&node),
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1"
        ]
    );
    assert_eq!(node.with(|st| st.head_revision), 1, "check changes nothing");
    assert_eq!(node.with(|st| st.text.clone()), before);
    let mode = fs::metadata(&plan).expect("plan").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the plan is private");
    assert!(run.stdout.contains(&plan_sha256(&plan)), "{}", run.stdout);
    assert!(
        !fs::read_to_string(&plan)
            .expect("plan")
            .contains(PLANTED_REFERENCE),
        "the plan holds no secret reference"
    );

    // A second check never replaces the plan.
    let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", &plan]);
    assert_eq!(run.code, i32::from(exit::FAILURE), "{}", run.stderr);
    assert!(run.stderr.contains("already exists"), "{}", run.stderr);
    assert!(lines(&node).is_empty(), "refused before the node is asked");
}

#[test]
fn a_plan_is_applied_only_on_confirmation_and_exactly_as_written() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let before = node.with(|st| st.text.clone());
    let plan = checked_plan(&fx, &node);

    // No confirmation, no apply.
    let run = fx.run(&node.url(), &["guide", "apply", &plan]);
    assert_eq!(run.code, i32::from(exit::NOT_CONFIRMED), "{}", run.stderr);
    assert!(
        run.stderr
            .contains("membership.max_tenants: 8 -> 12 (live)"),
        "the changes go where the question goes: {}",
        run.stderr
    );
    assert!(
        run.stderr
            .contains(&format!("--plan-sha256 {} --yes", plan_sha256(&plan))),
        "{}",
        run.stderr
    );
    assert!(
        lines(&node).iter().all(|line| !line.contains("/apply")),
        "nothing applied"
    );

    let digest = plan_sha256(&plan);
    let run = fx.run(
        &node.url(),
        &["guide", "apply", &plan, "--plan-sha256", &digest, "--yes"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("applied: revision 2"), "{}", run.stdout);
    let requests = node.take();
    let seen: Vec<&str> = requests.iter().map(|r| r.request_line.as_str()).collect();
    assert_eq!(
        seen,
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1",
            "POST /api/v1/config/apply HTTP/1.1"
        ]
    );
    assert_signed_by_operator(&requests[3]);
    let sent: Json = serde_json::from_slice(&requests[3].body).expect("apply body");
    assert_eq!(sent["node"], json!(node.did()));
    assert_eq!(sent["base_revision"], 1);
    assert_eq!(
        sent["changes"],
        json!([
            {"path": "membership.max_tenants", "value": 12},
            {"path": "limits.job_max_timeout_secs", "value": 7200},
        ]),
        "exactly the plan's changes"
    );
    let expected = preview(
        &before,
        &[
            Change::new("membership.max_tenants", 12_i64),
            Change::new("limits.job_max_timeout_secs", 7200_i64),
        ],
    )
    .expect("preview");
    assert_eq!(node.with(|st| st.text.clone()), expected.text());

    // Applying the same plan again sends nothing.
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("already applied"), "{}", run.stdout);
    assert_eq!(
        lines(&node),
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1"
        ],
        "the node is asked whether the plan would still change anything"
    );

    // Still so after an unrelated change moved the head.
    let renamed = preview(
        &node.with(|st| st.text.clone()),
        &[Change::new("node.name", "renamed")],
    )
    .expect("preview");
    node.with(|st| {
        renamed.text().clone_into(&mut st.text);
        st.head_revision = 3;
    });
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("already applied"), "{}", run.stdout);
    assert_eq!(
        node.with(|st| st.head_revision),
        3,
        "nothing was sent to apply"
    );
}

#[test]
fn check_reports_the_plan_as_json() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([{"path": "node.name", "value": "alpha"}]),
    );
    let plan = path_text(&fx, "plan.json");
    let run = fx.run(
        &node.url(),
        &["--json", "guide", "check", &file, "--plan", &plan],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let report = run.json();
    assert_eq!(report["base_revision"], 1);
    assert_eq!(report["plan"]["file"], plan);
    assert_eq!(report["plan"]["sha256"], plan_sha256(&plan));
    assert_eq!(report["changes"][0]["path"], "node.name");
    assert_eq!(report["errors"], json!([]));
    assert!(report.get("text").is_none(), "no configuration text");

    let written: Json = serde_json::from_slice(&fs::read(&plan).expect("plan")).expect("json");
    assert_eq!(written["plan"]["stratum_plan"], 1);
    assert_eq!(written["plan"]["node"], json!(node.did()));
    assert_eq!(written["plan"]["base_sha256"], report["base_sha256"]);
    assert_eq!(written["plan"]["result_sha256"], report["result_sha256"]);
}

#[test]
fn a_proposal_that_changes_nothing_writes_no_plan() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([{"path": "membership.max_tenants", "value": 8}]),
    );
    let plan = path_text(&fx, "plan.json");
    let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", &plan]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.stdout.contains("nothing to change"), "{}", run.stdout);
    assert!(!Path::new(&plan).exists());
}

#[test]
fn a_plan_edited_after_it_was_written_is_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    let original = fs::read_to_string(&plan).expect("plan");

    for (from, to) in [
        ("\"value\": 12", "\"value\": 10000"),
        ("membership.max_tenants", "limits.job_max_cpus"),
        ("\"base_revision\": 1", "\"base_revision\": 7"),
    ] {
        let edited = original.replace(from, to);
        assert_ne!(edited, original, "{from} is in the plan");
        fs::write(&plan, edited).expect("edit plan");
        let run = apply_pinned(&fx, &node, &plan);
        assert_refused(&run);
        assert!(run.stderr.contains("changed after"), "{}", run.stderr);
    }

    fs::write(&plan, original.replacen('{', "{\"force\": true,", 1)).expect("edit plan");
    let run = apply_pinned(&fx, &node, &plan);
    assert_refused(&run);
    assert!(run.stderr.contains("not a plan"), "{}", run.stderr);

    fs::write(&plan, &original).expect("restore plan");
    let other = "0".repeat(64);
    let run = fx.run(
        &node.url(),
        &["guide", "apply", &plan, "--plan-sha256", &other, "--yes"],
    );
    assert_refused(&run);
    assert!(run.stderr.contains("--plan-sha256"), "{}", run.stderr);

    assert!(lines(&node).is_empty(), "nothing was sent to the node");
    assert_eq!(node.with(|st| st.head_revision), 1);
}

#[test]
fn a_stale_plan_is_refused() {
    let fx = Fixture::new();

    // The head revision moved.
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    set_node_text(&node, &[Change::new("node.name", "renamed")]);
    node.with(|st| st.head_revision = 2);
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PLAN_STALE), "{}", run.stderr);
    assert!(
        run.stderr
            .contains("based on revision 1; the node is at revision 2"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("hint: "), "{}", run.stderr);
    assert_eq!(
        lines(&node),
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1"
        ]
    );
    assert_eq!(node.with(|st| st.head_revision), 2, "nothing applied");
    drop(fs::remove_file(&plan));

    // The same revision number, another text (a restored node).
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    set_node_text(&node, &[Change::new("node.name", "restored")]);
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PLAN_STALE), "{}", run.stderr);
    assert!(lines(&node).iter().all(|line| !line.contains("/apply")));
    drop(fs::remove_file(&plan));

    // Another node at the same URL.
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    node.with(|st| st.node_key = support::key(OTHER_SECRET_HEX));
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PLAN_STALE), "{}", run.stderr);
    assert!(run.stderr.contains("made for node"), "{}", run.stderr);
    drop(fs::remove_file(&plan));

    // The node derives another result from the same changes.
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    node.with(|st| st.tamper = Tamper::PreviewText);
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PLAN_STALE), "{}", run.stderr);
    assert!(
        run.stderr.contains("derives a different configuration"),
        "{}",
        run.stderr
    );
    assert!(
        lines(&node).iter().all(|line| !line.contains("/apply")),
        "nothing applied"
    );
}

#[test]
fn the_nodes_own_conflict_stops_a_racing_apply() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    node.force(
        "/api/v1/config/apply",
        409,
        r#"{"error":{"code":"conflict","message":"base revision is not the head"}}"#,
    );
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::CONFLICT), "{}", run.stderr);
    assert_eq!(node.with(|st| st.head_revision), 1);
}

#[test]
fn a_change_the_plan_does_not_name_is_never_applied() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    let honest = preview(
        &schema().seed_text(),
        &[
            Change::new("membership.max_tenants", 12_i64),
            Change::new("limits.job_max_timeout_secs", 7200_i64),
            Change::new("federation.egress_enabled", true),
        ],
    )
    .expect("preview");
    let mut body = serde_json::to_value(&honest).expect("json");
    body["base_revision"] = json!(1);
    node.force("/api/v1/config/preview", 200, &body.to_string());
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PROTOCOL), "{}", run.stderr);
    assert!(
        run.stderr.contains("federation.egress_enabled"),
        "{}",
        run.stderr
    );
    assert!(
        lines(&node).iter().all(|line| !line.contains("/apply")),
        "nothing applied"
    );
}

#[test]
fn a_consistent_plan_outside_what_a_plan_may_hold_is_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    // The forged body must spell the character as the client writes it, raw:
    // the digest is over the client's own form, not the file's spelling.
    let hidden = format!(r#"[{{"path":"node.name","value":"a{}b"}}]"#, '\u{202e}');
    for (version, changes, expected) in [
        (
            1,
            r#"[{"path":"federation.egress_enabled","value":true}]"#,
            "changes[0]: federation.egress_enabled is reserved",
        ),
        (
            1,
            r#"[{"path":"no.such.field","value":1}]"#,
            "changes[0]: unknown configuration path \"no.such.field\"",
        ),
        (
            1,
            hidden.as_str(),
            "changes[0]: node.name: the value holds a character that does not print as itself",
        ),
        (
            2,
            r#"[{"path":"membership.max_tenants","value":12}]"#,
            "the plan has version 2; this client reads version 1",
        ),
    ] {
        forge_plan(&plan, version, 1, changes, None);
        let run = apply_pinned(&fx, &node, &plan);
        assert_refused(&run);
        assert!(
            run.stderr.contains(expected),
            "the digest was accepted and the check refused ({expected}): {}",
            run.stderr
        );
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
}

#[test]
fn a_forged_plan_cannot_claim_to_be_already_applied() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    // A base that is not the head, and the digest of the node's present
    // text as the "result": the file alone says the plan is in effect.
    let present = stratum_node_core::Sha256Digest::of(node.with(|st| st.text.clone()).as_bytes());
    forge_plan(
        &plan,
        1,
        9,
        r#"[{"path":"membership.invitations_enabled","value":false}]"#,
        Some(&present.to_string()),
    );
    let run = apply_pinned(&fx, &node, &plan);
    assert_eq!(run.code, i32::from(exit::PLAN_STALE), "{}", run.stderr);
    assert!(!run.stdout.contains("already applied"), "{}", run.stdout);
    assert_eq!(
        lines(&node),
        [
            "GET /readyz HTTP/1.1",
            "GET /api/v1/config HTTP/1.1",
            "POST /api/v1/config/preview HTTP/1.1"
        ],
        "the node was asked, and nothing was applied"
    );
}

#[test]
fn yes_without_the_plans_sha256_is_a_usage_error() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    for flag in ["--yes", "-y"] {
        let run = fx.run(&node.url(), &["guide", "apply", &plan, flag]);
        assert_eq!(run.code, i32::from(exit::USAGE), "{}", run.stderr);
        assert!(run.stderr.contains("--plan-sha256"), "{}", run.stderr);
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
}

#[test]
fn the_question_is_asked_with_the_changes_in_front_of_it() {
    let fx = Fixture::new();
    let change = "  membership.max_tenants: 8 -> 12 (live)";
    let question = "apply this plan? [y/N]";
    // Standard output is a pipe in every case here, as under `> log`; with
    // --json the human lines are not written to it at all.
    for (json, answer, applied) in [
        (false, "y\n", true),
        (true, "y\n", true),
        (false, "n\n", false),
        (true, "\n", false),
    ] {
        let node = FakeNode::start_bound();
        let plan = checked_plan(&fx, &node);
        let mut args = vec!["guide", "apply", plan.as_str()];
        if json {
            args.insert(0, "--json");
        }
        let run = run_on_terminal(&fx, &node, &args, answer);
        let shown = run.stderr.find(change);
        let asked = run.stderr.find(question);
        assert!(
            matches!((shown, asked), (Some(shown), Some(asked)) if shown < asked),
            "json {json}: the change list comes before the question on standard error: {}",
            run.stderr
        );
        assert!(
            run.stderr.contains("+max_tenants = 12"),
            "the diff too: {}",
            run.stderr
        );
        let expected = if applied {
            0
        } else {
            i32::from(exit::NOT_CONFIRMED)
        };
        assert_eq!(run.code, expected, "json {json}: {}", run.stderr);
        assert_eq!(
            node.with(|st| st.head_revision),
            if applied { 2 } else { 1 },
            "json {json}, answer {answer:?}"
        );
        if json {
            assert_eq!(run.json()["applied"], applied);
            assert!(!run.stdout.contains(question), "{}", run.stdout);
        }
        drop(fs::remove_file(&plan));
    }
}

#[test]
fn apply_under_json_without_yes_shows_the_changes_and_is_not_confirmed() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    let run = fx.run(&node.url(), &["--json", "guide", "apply", &plan]);
    assert_eq!(run.code, i32::from(exit::NOT_CONFIRMED), "{}", run.stderr);
    assert!(
        run.stderr
            .contains("membership.max_tenants: 8 -> 12 (live)"),
        "{}",
        run.stderr
    );
    let report = run.json();
    assert_eq!(report["applied"], false);
    assert_eq!(report["changes"][0]["path"], "membership.max_tenants");
    assert!(
        lines(&node).iter().all(|line| !line.contains("/apply")),
        "nothing applied"
    );
}

#[test]
fn guide_apply_refuses_an_unconfigured_node() {
    let fx = Fixture::new();
    let bound = FakeNode::start_bound();
    let plan = checked_plan(&fx, &bound);
    let node = FakeNode::start();
    let run = apply_pinned(&fx, &node, &plan);
    assert_refused(&run);
    assert!(run.stderr.contains("stratum setup"), "{}", run.stderr);
    assert_eq!(lines(&node), ["GET /readyz HTTP/1.1"]);
}

#[test]
fn a_plan_that_others_can_read_is_refused() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    for mode in [0o640, 0o604, 0o660] {
        fs::set_permissions(&plan, fs::Permissions::from_mode(mode)).expect("chmod");
        let run = apply_pinned(&fx, &node, &plan);
        assert_eq!(
            run.code,
            i32::from(exit::FAILURE),
            "{mode:o}: {}",
            run.stderr
        );
        assert!(run.stderr.contains("wider than 0600"), "{}", run.stderr);
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
    fs::set_permissions(&plan, fs::Permissions::from_mode(0o600)).expect("chmod");
    assert_eq!(apply_pinned(&fx, &node, &plan).code, 0);
}

#[test]
fn a_symbolic_link_at_the_plan_path_is_never_followed() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let file = proposal(
        &fx,
        "proposal.json",
        &json!([{"path": "node.name", "value": "alpha"}]),
    );
    let existing = fx.path("precious.txt");
    fs::write(&existing, "keep me").expect("write");
    for (name, target) in [
        ("to-existing.json", existing.clone()),
        ("dangling.json", fx.path("not-there.json")),
    ] {
        let link = fx.path(name);
        symlink(&target, &link).expect("symlink");
        let plan = link.to_str().expect("utf8 path");
        let run = fx.run(&node.url(), &["guide", "check", &file, "--plan", plan]);
        assert_eq!(run.code, i32::from(exit::FAILURE), "{name}: {}", run.stderr);
        assert!(run.stderr.contains("already exists"), "{}", run.stderr);
        assert!(
            fs::symlink_metadata(&link)
                .expect("link")
                .file_type()
                .is_symlink(),
            "{name} is still a link"
        );
    }
    assert_eq!(fs::read_to_string(&existing).expect("read"), "keep me");
    assert!(
        !fx.path("not-there.json").exists(),
        "nothing written through"
    );
    assert!(lines(&node).is_empty(), "refused before the node is asked");

    // And a plan that is itself a link is not read.
    let plan = checked_plan(&fx, &node);
    let link = path_text(&fx, "plan-link.json");
    symlink(&plan, &link).expect("symlink");
    let run = apply_pinned(&fx, &node, &link);
    assert_eq!(run.code, i32::from(exit::FAILURE), "{}", run.stderr);
    assert!(run.stderr.contains("symbolic link"), "{}", run.stderr);
}

#[test]
fn hidden_characters_are_refused_in_a_proposal_and_escaped_when_stored() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    for hidden in ["\u{202e}", "\u{2067}", "\u{200b}", "\u{2028}"] {
        let file = proposal(
            &fx,
            "hidden.json",
            &json!([{"path": "node.name", "value": format!("node{hidden}evil")}]),
        );
        let run = fx.run(&node.url(), &["guide", "check", &file]);
        assert_refused(&run);
        assert!(
            run.stderr.contains("does not print as itself"),
            "{}",
            run.stderr
        );
        assert!(
            !run.stderr.contains(hidden) && !run.stderr.contains("evil"),
            "the value is not repeated: {:?}",
            run.stderr
        );
    }
    assert!(lines(&node).is_empty(), "nothing was sent to the node");

    // A name already stored with such a character (set some other way) is
    // escaped wherever a guide command shows it.
    set_node_text(&node, &[Change::new("node.name", "node\u{202e}evil")]);
    let file = proposal(
        &fx,
        "rename.json",
        &json!([{"path": "node.name", "value": "alpha"}]),
    );
    for args in [
        &["guide", "describe"][..],
        &["--json", "guide", "describe"],
        &["guide", "check", &file],
        &["--json", "guide", "check", &file],
    ] {
        let run = fx.run(&node.url(), args);
        assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
        assert!(
            !run.stdout.contains('\u{202e}') && !run.stderr.contains('\u{202e}'),
            "{args:?}: {:?}",
            run.stdout
        );
        assert!(
            run.stdout.contains("u{202e}"),
            "{args:?}: escaped, not dropped"
        );
    }
    let doc = fx.run(&node.url(), &["--json", "guide", "describe"]).json();
    let name = doc["fields"]
        .as_array()
        .and_then(|fields| fields.iter().find(|f| f["path"] == "node.name"))
        .expect("name")
        .clone();
    assert_eq!(name["current"], "node\\u{202e}evil");
    assert_eq!(name["escaped"], true);
}

#[test]
fn describe_includes_reserved_values_only_when_asked() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    set_node_text(
        &node,
        &[Change::new("secrets.pod_admin_key_ref", PLANTED_REFERENCE)],
    );
    let run = fx.run(&node.url(), &["guide", "describe"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(
        run.stdout
            .contains("listen.address = (withheld; pass --include-reserved to show)"),
        "{}",
        run.stdout
    );

    let run = fx.run(
        &node.url(),
        &["--json", "guide", "describe", "--include-reserved"],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let doc = run.json();
    assert_eq!(doc["reserved_values"], "included");
    let fields = doc["fields"].as_array().expect("fields");
    let field = |path: &str| fields.iter().find(|f| f["path"] == path).expect("field");
    assert_eq!(field("listen.address")["current"], "127.0.0.1:7460");
    assert_eq!(field("federation.egress_enabled")["current"], false);
    assert!(field("listen.address").get("current_withheld").is_none());
    let secret = field("secrets.pod_admin_key_ref");
    assert!(secret.get("current").is_none(), "never a secret reference");
    assert_eq!(secret["set"], true);
    assert!(!run.stdout.contains(PLANTED_REFERENCE), "{}", run.stdout);
}

#[test]
fn guide_apply_takes_no_set_argument() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let plan = checked_plan(&fx, &node);
    let run = fx.run(
        &node.url(),
        &["guide", "apply", &plan, "--set", "node.name=alpha", "--yes"],
    );
    assert_eq!(run.code, i32::from(exit::USAGE), "{}", run.stderr);
    assert!(lines(&node).is_empty(), "nothing was sent to the node");
}
