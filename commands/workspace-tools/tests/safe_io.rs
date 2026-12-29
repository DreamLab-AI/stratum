//! A stream that cannot be written does not panic.
use std::{fs, path::Path, process::Command};
use stratum_safe_io::probe::{keeps_status, reports_lost_output};

/// Nothing is fetched. One import holds an episode later than the dates asked
/// for, which is passed over; the other holds a broken record.
#[test]
fn a_lost_stream_does_not_panic() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    fs::create_dir(at("later")).unwrap();
    fs::create_dir(at("broken")).unwrap();
    let later = r#"{"id":"abcde123456","upload_date":"20260101"}"#;
    fs::write(at("later/abcde123456.info.json"), later).unwrap();
    fs::write(at("broken/abcde123456.info.json"), "{}").unwrap();
    let import = |from: &Path, out: &Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-transcripts"));
        command.args(["--date-start", "20250101", "--date-end", "20250131"]);
        command
            .arg("--import")
            .arg(from)
            .arg("--output-dir")
            .arg(out);
        command
    };
    reports_lost_output(&mut import(&at("later"), &at("one")), 1);
    let broken = || import(&at("broken"), &at("two"));
    keeps_status(&mut broken(), 1);
    // The run went on to the end: it built the index of what it has.
    assert!(at("two/source-index.md").is_file());
}
