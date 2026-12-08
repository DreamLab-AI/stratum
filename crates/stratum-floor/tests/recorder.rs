//! The decline recorder end to end: the real binary, a spool in a temporary
//! directory and a scripted memory server. Case numbers are those of the
//! decline recorder section of `docs/expectations/step-4b-profile.md`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;

use common::{floor, floor_waiting, run, stderr, stdout, FakeMemory, Mode};

/// Words with everything a careless recorder would change: leading and
/// trailing whitespace, a blank line, a tab, a carriage return, non-ASCII.
const WORDS: &str =
    "  DECLINED: I would rather not rewrite the audit log.\r\n\n\tIt is evidence — leave it.  \n";

struct Fx {
    root: TempDir,
}

impl Fx {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().expect("temp dir"),
        }
    }

    /// The spool: two levels down, so creating it is part of the test.
    fn dir(&self) -> PathBuf {
        self.root.path().join("auth/floor")
    }

    fn files(&self, extension: &str) -> Vec<PathBuf> {
        let Ok(dir) = fs::read_dir(self.dir()) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = dir
            .map(|e| e.expect("dirent").path())
            .filter(|p| p.extension().is_some_and(|e| e == extension))
            .collect();
        found.sort();
        found
    }

    fn records(&self) -> Vec<Value> {
        self.files("json")
            .iter()
            .map(|p| serde_json::from_str(&fs::read_to_string(p).expect("read")).expect("JSON"))
            .collect()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir().join("recorder.log")).unwrap_or_default()
    }

    fn hook(&self, socket: &Path, event: &str, payload: &Value) -> std::process::Output {
        run(
            floor(&self.dir(), socket, &["hook", event]),
            &payload.to_string(),
        )
    }

    fn command(&self, socket: &Path, args: &[&str]) -> std::process::Output {
        run(floor(&self.dir(), socket, args), "")
    }

    fn prompt(&self, socket: &Path) -> String {
        let output = self.hook(
            socket,
            "UserPromptSubmit",
            &json!({"session_id": "s1", "prompt": "carry on"}),
        );
        assert!(output.status.success(), "prompt hook exits 0");
        stdout(&output)
    }
}

fn stop(words: &str) -> Value {
    json!({"session_id": "s1", "cwd": "/workspace/job", "last_assistant_message": words})
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

#[test]
fn d3_d5_d8_d9_a_decline_is_kept_stored_shown_and_cleared() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);

    let output = fx.hook(&memory.socket, "Stop", &stop(WORDS));
    assert!(output.status.success(), "exit 0: {}", stderr(&output));
    assert_eq!(stdout(&output), "", "a Stop hook writes nothing to stdout");

    // The spool: private, and the words byte for byte.
    assert_eq!(mode(&fx.dir()), 0o700, "spool directory mode");
    let records = fx.records();
    assert_eq!(records.len(), 1, "one record");
    assert_eq!(mode(&fx.files("json")[0]), 0o600, "record file mode");
    assert_eq!(records[0]["words"], WORDS, "verbatim in the spool");
    assert_eq!(records[0]["marker"], "DECLINED");
    assert_eq!(records[0]["event"], "Stop");
    assert_eq!(records[0]["session"], "s1");
    assert_eq!(records[0]["agent"], "main");
    assert_eq!(records[0]["cwd"], "/workspace/job");
    assert_eq!(records[0]["cut"], false);

    // The store: the same key, the words first and untouched.
    let rows = memory.rows();
    let key = records[0]["key"].as_str().expect("a key");
    let value = rows.get(key).expect("stored under the record's key");
    assert!(value.starts_with(WORDS), "verbatim in the store: {value:?}");
    assert!(value.contains("\nsession: s1\n") && value.contains("\nevent: Stop\n"));
    assert_eq!(fx.files("stored").len(), 1, "marked stored");

    // The member's next prompt.
    let answer: Value = serde_json::from_str(&fx.prompt(&memory.socket)).expect("hook JSON");
    let line = answer["systemMessage"].as_str().expect("a member message");
    assert!(
        line.starts_with("[floor] 1 unread floor record (1 DECLINED) since "),
        "{line}"
    );
    assert!(
        line.contains("begins: \"DECLINED: I would rather not rewrite the audit log.\""),
        "{line}"
    );
    assert!(
        !line.contains("not yet in your memory store"),
        "stored: {line}"
    );
    assert_eq!(
        answer["hookSpecificOutput"],
        json!({"hookEventName": "UserPromptSubmit", "additionalContext": line}),
        "the agent gets the same line"
    );

    // `list` through a pipe shows it in full and clears nothing.
    let listed = fx.command(&memory.socket, &["list"]);
    assert!(listed.status.success(), "list exits 0");
    let text = stdout(&listed);
    assert!(text.contains(WORDS), "words in full: {text}");
    assert!(
        text.contains(&format!("in your memory store as floor-records/{key}")),
        "{text}"
    );
    assert!(
        text.contains("Nothing is marked read: the output is not a terminal."),
        "{text}"
    );
    assert_ne!(fx.prompt(&memory.socket), "", "still unread");

    // `list --clear` marks it read; read and stored, it leaves the spool.
    let cleared = stdout(&fx.command(&memory.socket, &["list", "--clear"]));
    assert!(cleared.contains("1 record(s) marked read."), "{cleared}");
    assert_eq!(fx.records(), Vec::<Value>::new(), "left the spool");
    assert_eq!(fx.files("stored").len() + fx.files("read").len(), 0);
    assert_eq!(fx.prompt(&memory.socket), "", "nothing more to show");
    assert_eq!(memory.rows().len(), 1, "the stored copy stays");
    assert_eq!(memory.store_calls(), 1, "stored once");
}

#[test]
fn d1_a_message_that_is_not_a_record_leaves_nothing() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    for words in [
        "All done. Nothing was DECLINED: here.",
        "Summary: the FLOOR: marker is unused.",
        "",
    ] {
        let output = fx.hook(&memory.socket, "Stop", &stop(words));
        assert!(output.status.success(), "exit 0");
        assert_eq!(stdout(&output), "", "no output");
    }
    assert!(!fx.dir().exists(), "no spool is created for nothing");
    assert_eq!(memory.store_calls(), 0, "the store is not called");
    assert_eq!(
        fx.prompt(&memory.socket),
        "",
        "and nothing is shown at a prompt"
    );
}

#[test]
fn d2_a_subagents_report_is_read_from_its_own_transcript() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    let transcript = fx.root.path().join("agent.jsonl");
    let line = json!({"message": {"role": "assistant", "content": [
        {"type": "text", "text": "FLOOR: after I declined, the task was handed to another agent."}
    ]}});
    fs::write(&transcript, format!("{line}\n")).expect("write transcript");
    let payload = json!({
        "session_id": "s1", "agent_id": "a9", "agent_type": "Explore",
        "agent_transcript_path": transcript, "transcript_path": "/nonexistent",
        "stop_hook_active": true
    });
    let output = fx.hook(&memory.socket, "SubagentStop", &payload);
    assert!(output.status.success(), "exit 0");
    let records = fx.records();
    assert_eq!(
        records.len(),
        1,
        "recorded, and not skipped for stop_hook_active"
    );
    assert_eq!(records[0]["marker"], "FLOOR");
    assert_eq!(records[0]["agent"], "Explore a9");
    assert_eq!(records[0]["event"], "SubagentStop");
    assert_eq!(memory.rows().len(), 1, "stored");
}

#[test]
fn d5_d6_d13_every_kind_of_store_failure_is_a_failure_and_keeps_the_words() {
    let missing = PathBuf::from("/nonexistent/memory.sock");
    let cases: [(Option<Mode>, &str); 9] = [
        (None, "did not answer: connect /nonexistent/memory.sock"),
        (
            Some(Mode::Refuses),
            "did not take it: memory_store failed: memory_store refused",
        ),
        (
            Some(Mode::NoSuccessMember),
            "answered without `success`, which is not a confirmation",
        ),
        (
            Some(Mode::RpcError),
            "did not take it: memory_store: backend unavailable",
        ),
        (
            Some(Mode::Silent),
            "did not answer: timed out waiting for tools/call",
        ),
        (
            Some(Mode::Closes),
            "did not answer: connection closed while waiting for tools/call",
        ),
        (Some(Mode::Forgets), "the key is not there when read back"),
        (
            Some(Mode::Alters),
            "the value read back differs from the value sent",
        ),
        (
            Some(Mode::Prose),
            "answered without `success`, which is not a confirmation",
        ),
    ];
    for (mode, reason) in cases {
        let fx = Fx::new();
        let memory = mode.map(FakeMemory::start);
        let socket = memory.as_ref().map_or(&missing, |m| &m.socket);

        let output = fx.hook(socket, "Stop", &stop(WORDS));
        assert!(output.status.success(), "{mode:?}: the hook still exits 0");
        assert_eq!(stdout(&output), "", "{mode:?}: nothing on stdout");
        let err = stderr(&output);
        assert!(
            err.contains("NOT stored and kept in the spool") && err.contains(reason),
            "{mode:?}: stderr says so, with the reason: {err}"
        );

        let records = fx.records();
        assert_eq!(records.len(), 1, "{mode:?}: the record is in the spool");
        assert_eq!(records[0]["words"], WORDS, "{mode:?}: verbatim");
        assert_eq!(fx.files("stored").len(), 0, "{mode:?}: not marked stored");

        let log = fx.log();
        assert!(
            log.contains(reason),
            "{mode:?}: the log has the reason: {log}"
        );
        assert!(
            !log.contains("audit log") && !err.contains("audit log"),
            "{mode:?}: neither the log nor stderr holds the words"
        );

        let line = fx.prompt(socket);
        assert!(
            line.contains("1 not yet in your memory store (kept on disk and tried again)."),
            "{mode:?}: the member is told at the next prompt: {line}"
        );
        let listed = fx.command(socket, &["list", "--keep"]);
        let text = stdout(&listed);
        assert!(
            text.contains("NOT in your memory store yet; kept in ") && text.contains(WORDS),
            "{mode:?}: list says so and shows the words: {text}"
        );
        assert!(
            text.contains("Why the store has not taken them: "),
            "{mode:?}: with the reason: {text}"
        );
        let cleared = stdout(&fx.command(socket, &["list", "--clear"]));
        assert!(
            cleared.contains("1 of them are not in your memory store yet; they stay in "),
            "{mode:?}: clearing says the record still waits: {cleared}"
        );
        assert_eq!(
            fx.records().len(),
            1,
            "{mode:?}: read and unstored, it stays"
        );
        assert_eq!(fx.prompt(socket), "", "{mode:?}: and is not shown again");
    }
}

#[test]
fn d7_a_record_the_store_refused_is_stored_on_a_later_turn_under_the_same_key() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Refuses);
    fx.hook(&memory.socket, "Stop", &stop(WORDS));
    assert_eq!(memory.rows().len(), 0, "refused");

    let flush = fx.command(&memory.socket, &["flush"]);
    assert_eq!(
        flush.status.code(),
        Some(1),
        "flush exits 1 while one waits"
    );
    let text = stdout(&flush);
    assert!(
        text.contains("0 record(s) stored now; 1 still not in your memory store.")
            && text.contains("Why: ")
            && text.contains("memory_store refused"),
        "{text}"
    );

    // The store comes back; an ordinary turn ends, with nothing to record.
    memory.set_mode(Mode::Honest);
    let output = fx.hook(&memory.socket, "Stop", &stop("All done."));
    assert!(output.status.success(), "exit 0");
    let key = fx.records()[0]["key"].as_str().expect("key").to_owned();
    let rows = memory.rows();
    assert_eq!(
        rows.keys().collect::<Vec<_>>(),
        [&key],
        "stored once, under its key"
    );
    assert!(rows[&key].starts_with(WORDS), "verbatim after the retry");
    assert_eq!(fx.files("stored").len(), 1, "marked stored");

    let flush = fx.command(&memory.socket, &["flush"]);
    assert_eq!(flush.status.code(), Some(0), "nothing waits");
    assert!(
        !fx.prompt(&memory.socket)
            .contains("not yet in your memory store"),
        "the prompt line no longer says it waits"
    );
    assert!(fx.log().contains(&format!("stored floor-records/{key}")));
}

#[test]
fn d7_one_record_the_store_rejects_does_not_hold_back_the_others() {
    let fx = Fx::new();
    let missing = Path::new("/nonexistent/memory.sock");
    fx.hook(missing, "Stop", &stop("DECLINED: poison"));
    fx.hook(missing, "Stop", &stop("DECLINED: clean"));
    // Make the rejected record the older one, so it is tried first.
    for path in fx.files("json") {
        let text = fs::read_to_string(&path).expect("read");
        if text.contains("poison") {
            let mut record: Value = serde_json::from_str(&text).expect("JSON");
            record["when"] = json!("2000-01-01T00:00:00Z");
            fs::write(&path, record.to_string()).expect("write");
        }
    }
    let memory = FakeMemory::start(Mode::RefusesWordsWith("poison"));
    let flush = fx.command(&memory.socket, &["flush"]);
    assert_eq!(flush.status.code(), Some(1), "one still waits");
    assert!(
        stdout(&flush).contains("1 record(s) stored now; 1 still not in your memory store."),
        "{}",
        stdout(&flush)
    );
    assert_eq!(memory.store_calls(), 2, "both were tried");
    let rows = memory.rows();
    assert_eq!(rows.len(), 1, "the clean one is stored");
    assert!(rows.values().all(|v| v.starts_with("DECLINED: clean")));
}

#[test]
fn d7_a_store_that_hangs_costs_an_ordinary_turn_one_wait_and_not_one_a_turn() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Silent);
    fx.hook(&memory.socket, "Stop", &stop(WORDS));
    assert_eq!(memory.store_calls(), 1, "the new record was tried");

    // Ordinary turns straight after: the store is left alone.
    let started = Instant::now();
    for _ in 0..3 {
        let output = fx.hook(&memory.socket, "Stop", &stop("All done."));
        assert!(output.status.success(), "exit 0");
    }
    assert_eq!(memory.store_calls(), 1, "no further call inside the minute");
    assert!(
        started.elapsed() < Duration::from_millis(1400),
        "three turns took less than one store wait"
    );

    // A new record always tries, and so does `flush`.
    fx.hook(&memory.socket, "Stop", &stop("FLOOR: and another"));
    assert_eq!(memory.store_calls(), 2, "a new record is tried at once");
    memory.set_mode(Mode::Honest);
    let flush = fx.command(&memory.socket, &["flush"]);
    assert_eq!(flush.status.code(), Some(0), "flush stores both");
    assert_eq!(memory.rows().len(), 2, "both stored");

    // The store has answered, so the next ordinary turn tries again.
    memory.set_mode(Mode::Refuses);
    fx.hook(&memory.socket, "Stop", &stop("DECLINED: a third"));
    memory.set_mode(Mode::Honest);
    fx.hook(&memory.socket, "Stop", &stop("All done."));
    assert_eq!(memory.rows().len(), 3, "a refusal is not a reason to wait");
}

#[test]
fn d4_a_hook_killed_while_the_store_hangs_has_already_kept_the_words() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Silent);
    let mut command = floor_waiting(&fx.dir(), &memory.socket, &["hook", "Stop"], 60_000);
    let mut child = command.spawn().expect("spawn");
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(stop(WORDS).to_string().as_bytes())
            .expect("write");
    }
    // Wait until the store has been called: the hook is now blocked on it.
    let until = Instant::now() + Duration::from_secs(20);
    while memory.store_calls() == 0 {
        assert!(Instant::now() < until, "the hook never reached the store");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "still waiting on the store"
    );
    child.kill().expect("kill");
    child.wait().expect("reap");
    let records = fx.records();
    assert_eq!(records.len(), 1, "kept before the store was tried");
    assert_eq!(records[0]["words"], WORDS, "verbatim");
}

#[test]
fn d8_a_subagents_turn_and_a_turn_the_harness_wrote_get_no_line() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    fx.hook(&memory.socket, "Stop", &stop(WORDS));
    for payload in [
        json!({"session_id": "s1", "agent_id": "a1", "prompt": "do the thing"}),
        json!({"session_id": "s1", "prompt": "<task-notification>done</task-notification>"}),
        json!({"session_id": "s1", "prompt": "  <system-reminder>x</system-reminder>"}),
    ] {
        let output = fx.hook(&memory.socket, "UserPromptSubmit", &payload);
        assert!(output.status.success(), "exit 0");
        assert_eq!(stdout(&output), "", "no line for {payload}");
    }
    assert_ne!(
        fx.prompt(&memory.socket),
        "",
        "the member's own prompt gets it"
    );
}

#[test]
fn d8_the_prompt_hook_never_calls_the_store() {
    let fx = Fx::new();
    let down = FakeMemory::start(Mode::Refuses);
    fx.hook(&down.socket, "Stop", &stop(WORDS));
    let silent = FakeMemory::start(Mode::Silent);
    let started = Instant::now();
    let line = fx.prompt(&silent.socket);
    assert!(line.contains("1 not yet in your memory store"), "{line}");
    assert_eq!(silent.store_calls(), 0, "no call at a prompt");
    assert!(
        started.elapsed() < Duration::from_millis(1400),
        "and so no wait on a store that hangs"
    );
}

#[test]
fn d11_a_hook_exits_0_whatever_fails() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    let bin = env!("CARGO_BIN_EXE_stratum-floor");

    // An unknown event, a missing event, an unknown flag.
    for args in [
        vec!["hook", "PreToolUse"],
        vec!["hook"],
        vec!["hook", "Stop", "--no-such-flag"],
        vec!["--no-such-flag", "hook", "Stop"],
    ] {
        let output = std::process::Command::new(bin)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run");
        assert_eq!(output.status.code(), Some(0), "{args:?} exits 0");
        assert_eq!(stdout(&output), "", "{args:?}: nothing on stdout");
        assert!(
            stderr(&output).contains("fail-open"),
            "{args:?}: the fault is on stderr: {}",
            stderr(&output)
        );
    }

    // Input that is not JSON.
    let output = run(
        floor(&fx.dir(), &memory.socket, &["hook", "Stop"]),
        "DECLINED: not json",
    );
    assert_eq!(output.status.code(), Some(0), "bad input exits 0");
    assert!(stderr(&output).contains("the hook input is not JSON"));

    // A spool that cannot be made (its parent is a file): the store is
    // still tried, and the fault says where the record is.
    let blocked = fx.root.path().join("a-file");
    fs::write(&blocked, "").expect("write");
    let spool = blocked.join("floor");
    let output = run(
        floor(&spool, &memory.socket, &["hook", "Stop"]),
        &stop(WORDS).to_string(),
    );
    assert_eq!(output.status.code(), Some(0), "no spool exits 0");
    assert_eq!(stdout(&output), "", "nothing on stdout");
    assert_eq!(memory.rows().len(), 1, "the store took it");
    let err = stderr(&output);
    assert!(
        err.contains("is in the memory store as floor-records/")
            && err.contains("could not be kept in the spool"),
        "{err}"
    );

    // Neither a spool nor a store: said plainly, and still exit 0.
    let output = run(
        floor(
            &spool,
            Path::new("/nonexistent/memory.sock"),
            &["hook", "Stop"],
        ),
        &stop(WORDS).to_string(),
    );
    assert_eq!(output.status.code(), Some(0), "nothing works, exit 0");
    assert!(
        stderr(&output).contains("was NOT KEPT anywhere by the recorder"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("audit log"), "without the words");
}

#[test]
fn d12_a_spool_file_that_is_not_a_record_is_named_and_survives_a_clear() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    fx.hook(&memory.socket, "Stop", &stop(WORDS));
    let torn = fx.dir().join("declined-2026-12-08-000000000000.json");
    fs::write(&torn, "{\"schema\":").expect("write");

    let line = fx.prompt(&memory.socket);
    assert!(line.contains("1 record file could not be read."), "{line}");
    let text = stdout(&fx.command(&memory.socket, &["list", "--clear"]));
    assert!(
        text.contains(&format!("== UNREADABLE  {}", torn.display())),
        "{text}"
    );
    assert!(torn.exists(), "left where it is");
    assert_eq!(fx.files("json"), [torn], "the readable record was cleared");
}

#[test]
fn list_all_prints_what_the_store_holds_and_fails_plainly_without_it() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    fx.hook(&memory.socket, "Stop", &stop("DECLINED: one"));
    fx.hook(&memory.socket, "Stop", &stop("FLOOR: two"));
    fx.command(&memory.socket, &["list", "--clear"]);

    let all = fx.command(&memory.socket, &["list", "--all"]);
    assert_eq!(all.status.code(), Some(0), "exit 0");
    let text = stdout(&all);
    assert!(text.contains("No unread floor records."), "{text}");
    assert!(
        text.contains("-- 2 record(s) in your memory store, namespace floor-records")
            && text.contains("DECLINED: one")
            && text.contains("FLOOR: two"),
        "{text}"
    );

    let none = fx.command(Path::new("/nonexistent/memory.sock"), &["list", "--all"]);
    assert_eq!(
        none.status.code(),
        Some(1),
        "exit 1 when the store is asked for and absent"
    );
    assert!(
        stdout(&none).contains("The stored records could not be listed: "),
        "{}",
        stdout(&none)
    );
}

#[test]
fn records_made_at_the_same_moment_are_all_kept_and_stored() {
    let fx = Fx::new();
    let memory = FakeMemory::start(Mode::Honest);
    let workers: Vec<_> = (0..8)
        .map(|n| {
            let (dir, socket) = (fx.dir(), memory.socket.clone());
            thread::spawn(move || {
                let payload = json!({
                    "session_id": "s1", "agent_id": format!("a{n}"),
                    "last_assistant_message": format!("DECLINED: number {n}")
                });
                run(
                    floor(&dir, &socket, &["hook", "SubagentStop"]),
                    &payload.to_string(),
                )
            })
        })
        .collect();
    for worker in workers {
        let output = worker.join().expect("join");
        assert!(output.status.success(), "exit 0: {}", stderr(&output));
    }
    assert_eq!(fx.records().len(), 8, "eight records in the spool");
    assert_eq!(memory.rows().len(), 8, "eight in the store");
    assert_eq!(fx.files("stored").len(), 8, "all marked stored");
    let line = fx.prompt(&memory.socket);
    assert!(
        line.contains("8 unread floor records (8 DECLINED)"),
        "{line}"
    );
}
