use serde_json::{json, Value};
use std::{fs, process::Command};
const AT: &str = "2026-01-01T23:59:59Z";
fn fixture(events: &[Value]) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let data = events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    for name in ["original.jsonl", "copy.jsonl"] {
        fs::write(tmp.path().join(name), &data).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_stratum-usage"))
        .args(["--patterns", "--until", "2026-01-01"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let body = String::from_utf8(output.stdout).unwrap();
    for secret in ["private", "SECRET", "token=", "call_id", "stderr", "stdout"] {
        assert!(!body.contains(secret), "{body}")
    }
    serde_json::from_str(&body).unwrap()
}
fn codex(session: usize, id: usize) -> [Value; 2] {
    [
        json!({"type":"session_meta","payload":{"id":format!("private-{session}")}}),
        json!({"type":"event_msg","timestamp":AT,"payload":{"type":"exec_command_end","call_id":format!("private-{id}"),"status":"completed","command":["/bin/bash","-lc",format!("cargo test private-{id} --token=SECRET")],"exit_code":0,"stderr":"","stdout":"private"}}),
    ]
}
fn claude(id: usize) -> [Value; 2] {
    [
        json!({"type":"assistant","sessionId":"private-claude","message":{"content":[{"type":"tool_use","id":id.to_string(),"name":"Bash","input":{"command":"cargo test private --token=SECRET"}}]}}),
        json!({"type":"user","sessionId":"private-claude","timestamp":AT,"toolUseResult":{"stderr":""},"message":{"content":[{"type":"tool_result","tool_use_id":id.to_string(),"content":"private","is_error":false}]}}),
    ]
}
#[test]
fn independent_floor_and_bound() {
    let mut events = Vec::new();
    for i in 0..20 {
        events.extend(codex(0, i));
    }
    let report = fixture(&events);
    assert_eq!(report["from"], "2025-10-04");
    let row = &report["patterns"][0];
    assert_eq!(row["gate"], "insufficient-sessions");
    assert_eq!(row["effective_samples"], 1.);
    assert_eq!(row["distinct_commands"], 20);
    assert_eq!(row["samples"], 20);
    assert!((row["wilson"].as_f64().unwrap() - 0.20654329147).abs() < 1e-9);
    assert!(row["wilson_uncorrected"].as_f64().unwrap() > 0.8);
    events.extend(codex(1, 21));
    events.extend(claude(22));
    let checked = fixture(&events);
    let reviewed = &checked["patterns"][0];
    assert_eq!(reviewed["gate"], "review");
    assert_eq!(reviewed["sessions"], 3);
    assert_eq!(reviewed["id"], row["id"]);
    assert_eq!(reviewed["samples"], 22);
}
#[test]
fn partial_evidence_is_not_a_failure() {
    let mut events = Vec::new();
    for i in 0..10 {
        let [mut input, mut output] = claude(i);
        match i {
            0 => output["toolUseResult"]["stderr"] = json!("private"),
            1 | 2 => {
                let b = &mut output["message"]["content"][0];
                b["is_error"] = json!(true);
                b["content"] = json!(if i == 1 {
                    "Exit code 1\nprivate"
                } else {
                    "Permission to use Bash denied"
                });
            }
            3 => output["toolUseResult"]["interrupted"] = json!(true),
            4 => {
                output["message"]["content"][0]["content"] =
                    json!("[Tool result missing due to internal error]")
            }
            5 => {
                input["message"]["content"][0]["input"]["command"] =
                    json!("cargo test && echo private")
            }
            6 => output["timestamp"] = json!("2025-01-01T00:00:00Z"),
            7 => output["timestamp"] = json!("2025-12-18T23:59:59Z"),
            8 => output["message"]["content"][0]["is_error"] = Value::Null,
            _ => {
                events.push(output.clone());
                output["toolUseResult"]["stderr"] = json!("conflict");
            }
        }
        events.extend([output, input]);
    }
    let report = fixture(&events);
    assert_eq!(report["excluded_calls"], 6);
    assert_eq!(report["outside_window"], 1);
    let row = &report["patterns"][0];
    assert_eq!(row["gate"], "below-sample-floor");
    assert_eq!(row["samples"], 3);
    assert_eq!(row["ambiguous"], 1);
    assert_eq!(row["failed"], 1);
    assert_eq!(row["clean"], 1);
    assert_eq!(row["weighted_clean_fraction"], 0.2);
}
#[test]
fn missing_combined_or_conflicting_codex_results() {
    let [s, mut o] = codex(0, 1);
    let mut events = vec![s, o.clone()];
    o["payload"]["status"] = json!("failed");
    o["payload"]["exit_code"] = json!(1);
    events.push(o);
    events.push(json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"2"}}));
    events.push(json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"2","output":"Process exited with code 0"}}));
    let report = fixture(&events);
    assert_eq!(report["excluded_calls"], 2);
    assert_eq!(report["patterns"], json!([]));
}
