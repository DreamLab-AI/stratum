//! Exercise the installed CLI recording format.
use std::process::Command;
#[test]
fn recording() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("demo.cast");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stratum-animate"));
    cmd.args(["voice", "--seconds", "1", "--fps", "4", "--cast"])
        .arg(&path);
    assert!(cmd.status().unwrap().success(), "cast was written");
    let data = std::fs::read_to_string(&path).unwrap();
    let rows: Vec<serde_json::Value> = data
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows[0]["version"], 2);
    assert_eq!(rows.len(), 5);
    for (row, t) in rows[1..].iter().zip([0., 0.25, 0.5, 0.75]) {
        assert_eq!(row[0], t);
    }
    assert!(data.contains("Capybara"), "recording contains voice scene");
    assert!(
        !cmd.output().unwrap().status.success(),
        "existing cast is protected"
    );
}
