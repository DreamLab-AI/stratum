//! `stratum-rvf pack` and `stratum-rvf verify`, through the built binary.
//!
//! The commands are local: no node, no key file and no network exist in these
//! tests, and the binary is run with no `STRATUM_*` variable set.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn stratum(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-rvf"))
        .args(args)
        .output()
        .expect("the stratum binary runs")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exited normally")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn write_input(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("records.jsonl");
    fs::write(
        &path,
        concat!(
            "{\"namespace\":\"notes\",\"key\":\"a\",\"value\":{\"text\":\"one\"}}\n",
            "{\"namespace\":\"notes\",\"key\":\"b\",\"value\":\"two\"}\n",
        ),
    )
    .expect("input written");
    path
}

#[test]
fn pack_then_verify_succeeds_and_each_damage_has_its_own_exit_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_input(dir.path());
    let store = dir.path().join("export.rvf");
    let pin = dir.path().join("export.rvf.pin");

    let packed = stratum(&[
        "pack",
        input.to_str().expect("utf-8"),
        "--out",
        store.to_str().expect("utf-8"),
    ]);
    assert_eq!(code(&packed), 0, "{}", text(&packed.stderr));
    assert!(text(&packed.stdout).contains("packed 2 records"));
    assert!(
        pin.exists(),
        "the pin record defaults to the store plus .pin"
    );

    let ok = stratum(&["verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&ok), 0, "{}", text(&ok.stderr));
    assert!(text(&ok.stdout).contains("verified"));
    assert!(
        text(&ok.stderr).contains("integrity against the pin record only"),
        "an unattested pin says so"
    );

    let original = fs::read(&store).expect("store read");

    // A byte outside the signed commitments: the digest alone sees it.
    let mut digest_only = original.clone();
    digest_only[0] ^= 1;
    fs::write(&store, &digest_only).expect("written");
    let refused = stratum(&["verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&refused), 65, "{}", text(&refused.stderr));
    assert!(text(&refused.stderr).contains("SHA-256"));

    // A damaged signature page.
    let mut signature = original.clone();
    let last = signature.len() - 5;
    signature[last] ^= 1;
    fs::write(&store, &signature).expect("written");
    let refused = stratum(&["verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&refused), 66, "{}", text(&refused.stderr));

    // A truncated tail.
    fs::write(&store, &original[..original.len() - 4096]).expect("written");
    let refused = stratum(&["verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&refused), 68, "{}", text(&refused.stderr));
    assert!(text(&refused.stderr).contains("truncated"));

    // A store signed by another pack's key.
    let other = dir.path().join("other.rvf");
    let other_pack = stratum(&[
        "pack",
        input.to_str().expect("utf-8"),
        "-o",
        other.to_str().expect("utf-8"),
    ]);
    assert_eq!(code(&other_pack), 0);
    let refused = stratum(&[
        "verify",
        other.to_str().expect("utf-8"),
        "--pin",
        pin.to_str().expect("utf-8"),
    ]);
    assert_eq!(code(&refused), 71, "{}", text(&refused.stderr));

    // A missing pin record.
    fs::write(&store, &original).expect("restored");
    fs::remove_file(&pin).expect("pin removed");
    let refused = stratum(&["verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&refused), 73, "{}", text(&refused.stderr));
}

#[test]
fn pack_reads_standard_input_and_reports_json() {
    use std::io::Write as _;
    use std::process::Stdio;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("s.rvf");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-rvf"))
        .args(["--json", "pack", "-", "--out"])
        .arg(&store)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawned");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"{\"namespace\":\"n\",\"key\":\"k\",\"value\":1}\n")
        .expect("written");
    let output = child.wait_with_output().expect("finished");
    assert_eq!(code(&output), 0, "{}", text(&output.stderr));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).expect("one JSON value");
    assert_eq!(json["record_count"], 1);
    assert_eq!(json["pin_record"]["key_suite"], "ed25519");

    let verified = stratum(&["--json", "verify", store.to_str().expect("utf-8")]);
    assert_eq!(code(&verified), 0);
    let json: serde_json::Value = serde_json::from_slice(&verified.stdout).expect("JSON");
    assert_eq!(json["verified"], true);
    assert_eq!(json["attested"], false);
}

#[test]
fn pack_refuses_its_input_with_exit_74_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = dir.path().join("dup.jsonl");
    fs::write(
        &input,
        concat!(
            "{\"namespace\":\"n\",\"key\":\"a\",\"value\":1}\n",
            "{\"namespace\":\"n\",\"key\":\"a\",\"value\":2}\n",
        ),
    )
    .expect("input written");
    let store = dir.path().join("x.rvf");
    let refused = stratum(&[
        "pack",
        input.to_str().expect("utf-8"),
        "--out",
        store.to_str().expect("utf-8"),
    ]);
    assert_eq!(code(&refused), 74, "{}", text(&refused.stderr));
    assert!(text(&refused.stderr).contains("line 2 repeats"));
    assert!(!store.exists(), "no store was written");
    assert!(
        !dir.path().join("x.rvf.pin").exists(),
        "no pin record either"
    );
}

#[test]
fn pack_will_not_overwrite_without_force() {
    let dir = tempfile::tempdir().expect("tempdir");
    let input = write_input(dir.path());
    let store = dir.path().join("x.rvf");
    let args = [
        "pack",
        input.to_str().expect("utf-8"),
        "--out",
        store.to_str().expect("utf-8"),
    ];
    assert_eq!(code(&stratum(&args)), 0);
    let again = stratum(&args);
    assert_eq!(code(&again), 64, "{}", text(&again.stderr));
    let mut forced = args.to_vec();
    forced.push("--force");
    assert_eq!(code(&stratum(&forced)), 0);
}

#[test]
fn the_help_text_lists_the_exit_codes() {
    let help = stratum(&["--help"]);
    let stdout = text(&help.stdout);
    for line in ["65  verify", "74  pack"] {
        assert!(stdout.contains(line), "missing {line:?}");
    }
}

#[test]
fn a_bad_command_line_exits_64_and_help_and_version_exit_0() {
    for args in [
        &["verify"][..],
        &["pack", "x.jsonl"][..],
        &["serve", "--socket", "s"][..],
        &["frobnicate"][..],
    ] {
        let refused = stratum(args);
        assert_eq!(code(&refused), 64, "{args:?}: {}", text(&refused.stderr));
    }
    for args in [&["--help"][..], &["pack", "--help"][..], &["--version"][..]] {
        let ok = stratum(args);
        assert_eq!(code(&ok), 0, "{args:?}");
        assert!(!ok.stdout.is_empty(), "{args:?} prints to standard output");
    }
}

#[test]
fn a_refusal_under_json_is_one_object_on_standard_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("none.rvf");
    let refused = stratum(&["--json", "verify", missing.to_str().expect("utf-8")]);
    assert_eq!(code(&refused), 73, "{}", text(&refused.stderr));
    let json: serde_json::Value = serde_json::from_slice(&refused.stderr).expect("one JSON value");
    assert_eq!(json["error"]["code"], "rvf_pin_invalid");
    assert_eq!(json["exit_code"], 73);
    assert_eq!(refused.stdout, b"", "nothing on standard output");
}
