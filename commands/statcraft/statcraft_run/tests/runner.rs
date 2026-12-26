use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(code: &str, extra: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_statcraft-run"))
        .args(["run", "tests/input.csv", "-"])
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(code.as_bytes());
    child.wait_with_output().unwrap()
}
#[test]
fn csv_measurements_keep_input_precision() {
    let result = run("DESCRIPTIVES /VARIABLES=x.", &[]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        data["dataset"],
        serde_json::json!({"cases":3,"variables":1})
    );
    let mean = data["results"][0]["result"][0]["mean"].as_f64().unwrap();
    assert!((mean - (0.123456 + 0.654321 + 0.246813) / 3.).abs() < 1e-12);
}
#[test]
fn reject_unusable_script_or_sheet() {
    for (s, extra) in [
        ("", vec![]),
        ("NOTACOMMAND.", vec![]),
        ("DESCRIPTIVES /VARIABLES=x.", vec!["--sheet", "bogus"]),
    ] {
        assert!(!run(s, &extra).status.success());
    }
}
