//! Step 4f, SJ31 to SJ33: `stratum app install --calendar`, `stratum app
//! schedule` and `stratum app run` against the stand-in gate, whose
//! scripted controller serves the tenant routes.

mod gate_support;
mod support;

use gate_support::{GateRequest, StandInGate};
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, SCHEDULE_STATEMENT};
use stratum_node_core::{calendar_time_text, CalendarSchedule, DidNostr, MemberState, UnixTime};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

/// The application the tests approve.
const APP_ID: &str = "0123456789abcdef0123456789abcdef";

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

/// The report application's manifest, with `schedule` as its `schedule`
/// member when given.
fn manifest(schedule: Option<&Json>) -> Json {
    let mut manifest = json!({
        "name": "report",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
        ],
        "workspace": "none",
        "max_body_bytes": 1_048_576,
    });
    if let Some(schedule) = schedule {
        manifest["schedule"] = schedule.clone();
    }
    manifest
}

/// A gate with the tenant active, a root ACL and the application approved.
fn setup(manifest: &Json) -> StandInGate {
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let root = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
         <#owner> a acl:Authorization; acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; \
         acl:default </pods/{pk}/>; acl:mode acl:Read, acl:Write, acl:Control.\n"
    );
    gate.put(&format!("/pods/{pk}.acl"), "text/turtle", root.as_bytes());
    gate.approve(APP_ID, manifest);
    gate
}

/// Runs a tenant command against `gate`.
fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

/// The JSON bodies of the `POST`s to `path` among `requests`.
fn posted(requests: &[GateRequest], path: &str) -> Vec<Json> {
    requests
        .iter()
        .filter(|r| r.method == "POST" && r.path() == path)
        .map(|r| serde_json::from_slice(&r.body).expect("a JSON body"))
        .collect()
}

/// Standard output with every run of whitespace as one space, so that a
/// phrase is found however the terminal wrapped it.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Installs on `cron` with `--yes`; returns the installation.
fn install(fx: &Fixture, gate: &StandInGate, cron: &str) -> String {
    let out = run(
        fx,
        gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--calendar",
            cron,
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    out.json()["installation"]
        .as_str()
        .expect("installation")
        .to_owned()
}

/// SJ31: `--calendar` is parsed by the node's own parser before anything
/// is sent, and a refusal is exit 64; `--schedule` with `--calendar` is
/// exit 64.
#[test]
#[expect(clippy::too_many_lines, reason = "a table of refused command lines")]
fn sj31_a_schedule_the_parser_refuses_is_exit_64_and_nothing_is_sent() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    for (what, args) in [
        (
            "no possible date",
            vec![
                "app",
                "install",
                APP_ID,
                "--calendar",
                "0 0 30 2 *",
                "--yes",
            ],
        ),
        (
            "a weekday name",
            vec![
                "app",
                "install",
                APP_ID,
                "--calendar",
                "0 6 * * mon",
                "--yes",
            ],
        ),
        (
            "a macro",
            vec!["app", "install", APP_ID, "--calendar", "@daily", "--yes"],
        ),
        (
            "six fields",
            vec![
                "app",
                "install",
                APP_ID,
                "--calendar",
                "0 0 6 * * *",
                "--yes",
            ],
        ),
        (
            "both day fields",
            vec!["app", "install", APP_ID, "--calendar", "0 6 1 * 1", "--yes"],
        ),
        (
            "Sunday as 7",
            vec!["app", "install", APP_ID, "--calendar", "0 6 * * 7", "--yes"],
        ),
        (
            "--schedule with --calendar",
            vec![
                "app",
                "install",
                APP_ID,
                "--schedule",
                "300",
                "--calendar",
                "*/5 * * * *",
                "--yes",
            ],
        ),
        (
            "--missed without --calendar",
            vec!["app", "install", APP_ID, "--missed", "skip", "--yes"],
        ),
        (
            "an unknown policy",
            vec![
                "app",
                "install",
                APP_ID,
                "--calendar",
                "*/5 * * * *",
                "--missed",
                "always",
                "--yes",
            ],
        ),
    ] {
        let out = run(&fx, &gate, &args);
        assert_eq!(out.code, i32::from(exit::USAGE), "{what}: {}", out.stderr);
        assert!(gate.take().is_empty(), "{what}: nothing was sent");
    }
    // The refusal says which rule, in the parser's own words.
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--calendar", "0 6 1 * 1", "--yes"],
    );
    assert!(
        flat(&out.stderr).contains("day-of-month and day-of-week cannot both be restricted"),
        "the parser's reason is shown: {}",
        out.stderr
    );
    // A schedule in `app schedule set` is checked the same way.
    let id = install(&fx, &gate, "*/5 * * * *");
    gate.take();
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 0 31 4 *",
            "--yes",
        ],
    );
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
    assert!(gate.take().is_empty(), "nothing was sent");
}

/// SJ31: the install preview prints the next three occurrences in UTC and
/// the missed-run rule, and the request carries the schedule and policy.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one install followed from the preview to the view"
)]
fn sj31_the_install_preview_prints_the_next_three_runs_in_utc_and_the_missed_run_rule() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let before = UnixTime::from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_secs(),
    );
    // Not confirmed: the preview is printed and nothing is written.
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--calendar", "30  6 * * 1-5"],
    );
    assert_eq!(out.code, i32::from(exit::NOT_CONFIRMED), "{}", out.stderr);
    let shown = flat(&out.stdout);
    assert!(
        shown.contains("schedule: 30 6 * * 1-5 (UTC)"),
        "{}",
        out.stdout
    );
    // The three runs after the time the command ran. (A run that started a
    // second before 06:30 UTC on a weekday would see the next three; the
    // text is computed both ways.)
    let calendar: CalendarSchedule = "30 6 * * 1-5".parse().expect("schedule");
    let runs = |from: UnixTime| {
        let mut runs = Vec::new();
        let mut after = from;
        for _ in 0..3 {
            after = calendar.next_after(after).expect("next");
            runs.push(calendar_time_text(after));
        }
        format!("next runs: {}", runs.join("; "))
    };
    let later = UnixTime::from_secs(before.as_secs() + 120);
    assert!(
        shown.contains(&runs(before)) || shown.contains(&runs(later)),
        "the next three runs in UTC ({}): {}",
        runs(before),
        out.stdout
    );
    assert_eq!(
        shown.matches(" 06:30 UTC").count(),
        3,
        "three occurrences, each at 06:30 UTC: {}",
        out.stdout
    );
    assert!(
        shown.contains(
            "missed runs: run-latest: at most the latest missed run is made up, once, however \
             late"
        ),
        "the missed-run rule: {}",
        out.stdout
    );
    assert!(shown.contains(&flat(SCHEDULE_STATEMENT)), "{}", out.stdout);
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(creates.len(), 1, "one create");
    assert_eq!(creates[0]["schedule_secs"], 0, "no interval");
    assert_eq!(
        creates[0]["schedule"],
        json!({"cron": "30 6 * * 1-5", "tz": "UTC"}),
        "the schedule, as the parser normalised it"
    );
    assert_eq!(
        creates[0]["missed"], "run_latest",
        "the policy is always written"
    );

    // With `--missed skip` and `--yes`: the rule in the preview, the policy
    // in the request, and the schedule in the result and the view.
    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--calendar",
            "0 */6 * * *",
            "--missed",
            "skip",
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let report = out.json();
    assert_eq!(
        report["schedule"],
        json!({"cron": "0 */6 * * *", "tz": "UTC"}),
        "{report}"
    );
    assert_eq!(report["missed"], "skip", "{report}");
    assert_eq!(
        report["next_runs"].as_array().map(Vec::len),
        Some(3),
        "{report}"
    );
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(creates[0]["missed"], "skip", "the policy asked for");
    let id = report["installation"].as_str().expect("installation");
    let shown = run(&fx, &gate, &["app", "show", id]);
    assert!(
        flat(&shown.stdout).contains("schedule: 0 */6 * * * (UTC), missed runs: skip"),
        "{}",
        shown.stdout
    );
    let listed = run(&fx, &gate, &["app", "list"]);
    assert!(
        flat(&listed.stdout).contains("schedule 0 */6 * * * (UTC), missed runs: skip"),
        "{}",
        listed.stdout
    );

    // An interval install is as before: no schedule member in the request.
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--schedule", "3600", "--yes"],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        flat(&out.stdout).contains("schedule: every 3600 s"),
        "{}",
        out.stdout
    );
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(creates[0]["schedule_secs"], 3600, "the interval");
    assert!(creates[0].get("schedule").is_none(), "{}", creates[0]);
    assert!(creates[0].get("missed").is_none(), "{}", creates[0]);
}

/// SJ31: where the application's manifest allows only `skip`, a policy
/// left out is `skip`, in the preview and in the request.
#[test]
fn sj31_a_policy_left_out_is_skip_where_the_application_allows_nothing_else() {
    let fx = Fixture::new();
    let gate = setup(&manifest(Some(&json!({"missed": "skip"}))));
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--calendar", "0 6 * * *", "--yes"],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        flat(&out.stdout).contains("missed runs: skip: a run more than 300 s late is not made"),
        "{}",
        out.stdout
    );
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(
        creates[0]["missed"], "skip",
        "the only policy the manifest allows"
    );
}

/// The catalogue shows the bounds an application's manifest sets on a
/// schedule, so a member sees them before choosing one.
#[test]
fn the_catalogue_shows_an_applications_schedule_bounds() {
    let fx = Fixture::new();
    let gate = setup(&manifest(Some(
        &json!({"min_interval_secs": 3600, "missed": "skip"}),
    )));
    let out = run(&fx, &gate, &["app", "catalogue"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let shown = flat(&out.stdout);
    assert!(
        shown.contains("schedule: at least 3600 s between two runs"),
        "{}",
        out.stdout
    );
    assert!(shown.contains("schedule: never run late"), "{}", out.stdout);

    let plain = setup(&manifest(None));
    let out = run(&fx, &plain, &["app", "catalogue"]);
    assert!(!out.stdout.contains("schedule:"), "{}", out.stdout);
}

/// SJ32: `stratum app schedule show|set|pause|resume` send the route of
/// SJ9.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "each schedule command in turn against one installation"
)]
fn sj32_app_schedule_shows_sets_pauses_and_resumes_through_the_schedule_route() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let id = install(&fx, &gate, "*/5 * * * *");
    let route = format!("/api/v1/installations/{id}/schedule");
    gate.take();

    let shown = run(&fx, &gate, &["app", "schedule", &id, "show"]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    let text = flat(&shown.stdout);
    for line in [
        "schedule: */5 * * * * (UTC)",
        "missed runs: run-latest",
        "paused: no",
        "revision: 1",
        "next runs: ",
    ] {
        assert!(text.contains(line), "{line}: {}", shown.stdout);
    }
    assert_eq!(
        text.matches(" UTC;").count(),
        2,
        "three runs: {}",
        shown.stdout
    );
    assert!(
        posted(&gate.take(), &route).is_empty(),
        "show sends no change"
    );

    // Set.
    let set = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 6 * * *",
            "--missed",
            "skip",
            "--yes",
        ],
    );
    assert_eq!(set.code, 0, "{}", set.stderr);
    let answer = set.json();
    assert_eq!(answer["action"], "set", "{answer}");
    assert_eq!(
        answer["schedule"],
        json!({"cron": "0 6 * * *", "tz": "UTC", "missed": "skip", "paused": false, "rev": 2}),
        "{answer}"
    );
    assert_eq!(
        answer["next_runs"].as_array().map(Vec::len),
        Some(3),
        "{answer}"
    );
    let bodies = posted(&gate.take(), &route);
    assert_eq!(bodies.len(), 1, "one request");
    assert_eq!(bodies[0]["node"], json!(node()), "addressed to the node");
    assert!(bodies[0]["operation_id"].is_string(), "an operation ID");
    assert_eq!(bodies[0]["action"], "set", "action");
    assert_eq!(
        bodies[0]["schedule"],
        json!({"cron": "0 6 * * *", "tz": "UTC"}),
        "schedule"
    );
    assert_eq!(bodies[0]["missed"], "skip", "policy");

    // Set without a policy sends none: the rule in force is kept.
    let set = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 7 * * *",
            "--yes",
        ],
    );
    assert_eq!(set.code, 0, "{}", set.stderr);
    let text = flat(&set.stdout);
    assert!(
        text.contains("new schedule: 0 7 * * * (UTC)"),
        "{}",
        set.stdout
    );
    assert!(
        text.contains("missed runs: the rule in force is kept"),
        "{}",
        set.stdout
    );
    assert!(text.contains(&flat(SCHEDULE_STATEMENT)), "{}", set.stdout);
    assert!(
        text.contains("missed runs: skip"),
        "the answer keeps skip: {}",
        set.stdout
    );
    let bodies = posted(&gate.take(), &route);
    assert!(bodies[0].get("missed").is_none(), "{}", bodies[0]);

    // Pause and resume.
    let paused = run(&fx, &gate, &["app", "schedule", &id, "pause", "--yes"]);
    assert_eq!(paused.code, 0, "{}", paused.stderr);
    assert!(
        flat(&paused.stdout).contains("paused: yes"),
        "{}",
        paused.stdout
    );
    assert!(
        flat(&paused.stdout).contains("next runs: none while paused"),
        "{}",
        paused.stdout
    );
    let resumed = run(&fx, &gate, &["app", "schedule", &id, "resume", "--yes"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert!(
        flat(&resumed.stdout).contains("paused: no"),
        "{}",
        resumed.stdout
    );
    let bodies = posted(&gate.take(), &route);
    assert_eq!(
        bodies
            .iter()
            .map(|b| b["action"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        ["pause", "resume"],
        "the two changes"
    );
    for body in &bodies {
        assert!(body.get("schedule").is_none(), "{body}");
        assert!(body.get("missed").is_none(), "{body}");
        assert_eq!(body["node"], json!(node()), "addressed to the node");
    }

    // Without --yes and without a terminal, nothing is sent.
    let unasked = run(&fx, &gate, &["app", "schedule", &id, "pause"]);
    assert_eq!(
        unasked.code,
        i32::from(exit::NOT_CONFIRMED),
        "{}",
        unasked.stderr
    );
    assert!(posted(&gate.take(), &route).is_empty(), "nothing sent");

    // An interval installation has no calendar schedule to show or change.
    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--schedule",
            "600",
            "--yes",
        ],
    );
    let interval = out.json()["installation"].as_str().expect("id").to_owned();
    let shown = run(&fx, &gate, &["app", "schedule", &interval, "show"]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    assert!(
        flat(&shown.stdout).contains("schedule: every 600 s"),
        "{}",
        shown.stdout
    );
    assert!(
        flat(&shown.stdout).contains("has no calendar schedule"),
        "{}",
        shown.stdout
    );
    let fixed = run(
        &fx,
        &gate,
        &["app", "schedule", &interval, "pause", "--yes"],
    );
    assert_eq!(
        fixed.code,
        i32::from(exit::SCHEDULE_REFUSED),
        "schedule_fixed: {}",
        fixed.stderr
    );
}

/// SJ32: exit 58 for `schedule_too_frequent` and `schedule_fixed`, 59 for
/// `member_limit`.
#[test]
fn sj32_schedule_refusals_are_exit_58_and_the_member_limit_is_exit_59() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let id = install(&fx, &gate, "*/5 * * * *");
    let route = format!("/api/v1/installations/{id}/schedule");
    let refusal = |code: &str| {
        json!({"error": {"code": code, "message": "refused by the script"}}).to_string()
    };

    for (code, exit_code) in [
        ("schedule_too_frequent", exit::SCHEDULE_REFUSED),
        ("schedule_fixed", exit::SCHEDULE_REFUSED),
    ] {
        gate.force("POST", &route, 409, &refusal(code));
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "schedule",
                &id,
                "set",
                "--calendar",
                "0 6 * * *",
                "--yes",
            ],
        );
        assert_eq!(out.code, i32::from(exit_code), "{code}: {}", out.stderr);
        assert_eq!(exit_code, 58, "{code}");
        assert!(out.stderr.contains(code), "{code} is named: {}", out.stderr);
        assert!(
            out.stderr.contains("Nothing was stored"),
            "{code}: advice follows: {}",
            out.stderr
        );
    }
    for (code, exit_code) in [
        ("schedule_too_frequent", exit::SCHEDULE_REFUSED),
        ("schedule_fixed", exit::SCHEDULE_REFUSED),
        ("member_limit", exit::MEMBER_LIMIT),
    ] {
        gate.force("POST", "/api/v1/installations", 409, &refusal(code));
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "install",
                APP_ID,
                "--calendar",
                "*/5 * * * *",
                "--yes",
            ],
        );
        assert_eq!(out.code, i32::from(exit_code), "{code}: {}", out.stderr);
        assert!(out.stderr.contains(code), "{code} is named: {}", out.stderr);
    }
    assert_eq!(exit::MEMBER_LIMIT, 59, "member_limit");
    assert_eq!(exit::for_server_code("schedule_too_frequent"), 58);
    assert_eq!(exit::for_server_code("schedule_fixed"), 58);
    assert_eq!(exit::for_server_code("member_limit"), 59);
}

/// SJ25 (client half): `stratum app run` without `--period` sends no
/// period, and with one sends it as before.
#[test]
fn sj25_app_run_without_a_period_sends_none() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let id = install(&fx, &gate, "*/5 * * * *");
    let route = format!("/api/v1/installations/{id}/run");
    gate.take();

    let ran = run(&fx, &gate, &["--json", "app", "run", &id, "--yes"]);
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_eq!(ran.json()["period"], Json::Null, "no period named");
    assert_eq!(ran.json()["state"], "pending");
    let bodies = posted(&gate.take(), &route);
    assert!(bodies[0].get("period").is_none(), "{}", bodies[0]);

    let ran = run(&fx, &gate, &["app", "run", &id, "--period", "7", "--yes"]);
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert!(ran.stdout.contains("period 7: job"), "{}", ran.stdout);
    let bodies = posted(&gate.take(), &route);
    assert_eq!(bodies[0]["period"], 7, "the period as before");

    // A manual installation must name its period: the node says so.
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    let manual = out.json()["installation"].as_str().expect("id").to_owned();
    let refused = run(&fx, &gate, &["app", "run", &manual, "--yes"]);
    assert_eq!(
        refused.code,
        i32::from(exit::BAD_REQUEST),
        "{}",
        refused.stderr
    );
}

/// SJ33 (and SJ208): the help texts say UTC, the zone, at most the latest missed run, and never
/// two runs at once.
#[test]
fn sj33_the_help_texts_say_utc_at_most_the_latest_missed_run_and_never_two_runs_at_once() {
    let fx = Fixture::new();
    let help = |args: &[&str]| flat(&fx.run("http://127.0.0.1:9", args).stdout);

    let install = help(&["app", "install", "--help"]);
    for phrase in [
        "read in UTC",
        "follows that zone's summer time",
        "at most the latest missed run",
        "never two runs at once",
        "Sunday 0",
        "run-latest",
        "skip",
    ] {
        assert!(
            install.contains(phrase),
            "app install --help: {phrase}: {install}"
        );
    }

    let schedule = help(&["app", "schedule", "--help"]);
    for phrase in [
        "read in UTC",
        "at most the latest missed run",
        "never two runs at once",
    ] {
        assert!(
            schedule.contains(phrase),
            "app schedule --help: {phrase}: {schedule}"
        );
    }
    let set = help(&["app", "schedule", APP_ID, "set", "--help"]);
    for phrase in ["keeps the zone", "at most the latest missed run"] {
        assert!(
            set.contains(phrase),
            "app schedule set --help: {phrase}: {set}"
        );
    }
    let pause = help(&["app", "schedule", APP_ID, "pause", "--help"]);
    assert!(pause.contains("still works"), "pause --help: {pause}");

    let run = help(&["app", "run", "--help"]);
    for phrase in ["current minute (UTC)", "never two runs at once"] {
        assert!(run.contains(phrase), "app run --help: {phrase}: {run}");
    }

    let top = help(&["--help"]);
    for code in [
        "58 schedule_too_frequent or schedule_fixed",
        "59 member_limit",
    ] {
        assert!(top.contains(code), "--help: {code}: {top}");
    }
}

/// SJ208: `--tz` reads the fields in an IANA zone: the preview names it,
/// the request carries it, a zone the database does not list is a usage
/// error (exit 64) that sends nothing, and the repeat command names it.
#[test]
fn sj208_tz_names_the_zone_in_the_preview_and_the_request_and_a_bad_zone_sends_nothing() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "install",
            APP_ID,
            "--calendar",
            "30 6 * * 1-5",
            "--tz",
            "Europe/London",
        ],
    );
    assert_eq!(out.code, i32::from(exit::NOT_CONFIRMED), "{}", out.stderr);
    let shown = flat(&out.stdout);
    assert!(
        shown.contains("schedule: 30 6 * * 1-5 (Europe/London)"),
        "{}",
        out.stdout
    );
    assert!(
        shown.contains("--calendar \"30 6 * * 1-5\" --tz \"Europe/London\"")
            || flat(&out.stderr).contains("--calendar \"30 6 * * 1-5\" --tz \"Europe/London\""),
        "the repeat command names the zone: {} {}",
        out.stdout,
        out.stderr
    );
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(
        creates[0]["schedule"]["tz"], "Europe/London",
        "sent before the question"
    );

    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--calendar",
            "30 6 * * 1-5",
            "--tz",
            "Europe/London",
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let creates = posted(&gate.take(), "/api/v1/installations");
    assert_eq!(
        creates[0]["schedule"],
        json!({"cron": "30 6 * * 1-5", "tz": "Europe/London"}),
        "the zone is in the request"
    );

    for bad in ["europe/london", "Mars/Olympus", "UTC+1"] {
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "install",
                APP_ID,
                "--calendar",
                "30 6 * * 1-5",
                "--tz",
                bad,
                "--yes",
            ],
        );
        assert_eq!(out.code, i32::from(exit::USAGE), "{bad}: {}", out.stderr);
        assert!(
            posted(&gate.take(), "/api/v1/installations").is_empty(),
            "{bad}"
        );
    }
    // --tz without --calendar is refused by the parser.
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--tz", "Europe/London", "--yes"],
    );
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
}

/// SJ216: `app schedule set` without `--tz` keeps the zone the installation
/// has (the wire reads an absent zone as UTC, so the client sends the zone it
/// read), `--tz UTC` resets it, and the zone is always in the preview.
#[test]
fn sj216_set_without_tz_keeps_the_zone_and_tz_utc_resets_it() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--calendar",
            "0 9 * * *",
            "--tz",
            "Europe/London",
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let id = out.json()["installation"].as_str().expect("id").to_owned();
    let route = format!("/api/v1/installations/{id}/schedule");
    gate.take();

    // No --tz: the hour changes, the zone stays.
    let set = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 7 * * *",
            "--yes",
        ],
    );
    assert_eq!(set.code, 0, "{}", set.stderr);
    assert!(
        flat(&set.stdout).contains("new schedule: 0 7 * * * (Europe/London)"),
        "{}",
        set.stdout
    );
    assert!(
        flat(&set.stderr).contains("--calendar \"0 7 * * *\" --tz \"Europe/London\""),
        "the retry hint names the zone: {}",
        set.stderr
    );
    let bodies = posted(&gate.take(), &route);
    assert_eq!(
        bodies[0]["schedule"],
        json!({"cron": "0 7 * * *", "tz": "Europe/London"}),
        "the zone is kept and sent"
    );

    // --tz UTC resets it.
    let set = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 7 * * *",
            "--tz",
            "UTC",
            "--yes",
        ],
    );
    assert_eq!(set.code, 0, "{}", set.stderr);
    let bodies = posted(&gate.take(), &route);
    assert_eq!(
        bodies[0]["schedule"],
        json!({"cron": "0 7 * * *", "tz": "UTC"}),
        "UTC on request"
    );
    assert!(
        flat(&set.stdout).contains("new schedule: 0 7 * * * (UTC)"),
        "{}",
        set.stdout
    );

    // Without --tz again: now UTC is the zone kept.
    let set = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 6 * * *",
            "--yes",
        ],
    );
    assert_eq!(set.code, 0, "{}", set.stderr);
    let bodies = posted(&gate.take(), &route);
    assert_eq!(bodies[0]["schedule"]["tz"], "UTC");
}

/// SJ216: an installation with no calendar schedule is still refused by the
/// node, `schedule_fixed`, exit 58, when `set` is given no `--tz`.
#[test]
fn sj216_set_on_a_manual_installation_is_still_the_nodes_refusal() {
    let fx = Fixture::new();
    let gate = setup(&manifest(None));
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let id = out.json()["installation"].as_str().expect("id").to_owned();
    let set = run(
        &fx,
        &gate,
        &[
            "app",
            "schedule",
            &id,
            "set",
            "--calendar",
            "0 7 * * *",
            "--yes",
        ],
    );
    assert_eq!(
        set.code,
        i32::from(exit::SCHEDULE_REFUSED),
        "{}",
        set.stderr
    );
}
