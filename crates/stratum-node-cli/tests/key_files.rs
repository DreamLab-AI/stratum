//! Operator key files: creation mode, no overwrite, refusal of wide modes and
//! symbolic links, and output that names only the DID and npub.

mod support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt as _};

use stratum_node_cli::{exit, generate_key_file, load_key_file, KeyFileError, PrivateFileError};
use stratum_node_core::NostrSecretKey;
use support::{assert_no_secrets, key, write_mode, Fixture, OPERATOR_SECRET_HEX};

/// A URL nothing listens on: key commands must not touch the network.
const NOWHERE: &str = "http://127.0.0.1:9";

#[test]
fn generate_creates_a_0600_nsec_file_and_prints_only_did_and_npub() {
    let fx = Fixture::new();
    let out = fx.path("new.nsec");
    let run = fx.run(
        NOWHERE,
        &["key", "generate", "--out", out.to_str().expect("utf8")],
    );
    assert_eq!(run.code, i32::from(exit::OK), "stderr: {}", run.stderr);

    let mode = fs::metadata(&out).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "created with mode 0600");
    let text = fs::read_to_string(&out).expect("read key");
    assert!(
        text.starts_with("nsec1") && text.ends_with('\n'),
        "one nsec line"
    );
    assert_eq!(text.lines().count(), 1, "exactly one line");
    let generated = NostrSecretKey::from_nsec(text.trim_end()).expect("valid nsec");

    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!(
        lines,
        [generated.public().to_string(), generated.public().to_npub()],
        "stdout is the DID and npub only"
    );
    assert!(run.stderr.is_empty(), "nothing on stderr: {}", run.stderr);

    // The generated secret appears in no encoding on either stream.
    let secret_bytes = support_secret_bytes(text.trim_end());
    assert_no_secrets(&run, &secret_bytes);
}

/// Decodes an nsec to hex with the bech32 crate, independently of the CLI.
fn support_secret_bytes(nsec: &str) -> String {
    let (_, data) = bech32::decode(nsec).expect("bech32");
    hex::encode(data)
}

#[test]
fn generate_json_output_has_did_npub_and_path_only() {
    let fx = Fixture::new();
    let out = fx.path("json.nsec");
    let run = fx.run(
        NOWHERE,
        &[
            "--json",
            "key",
            "generate",
            "--out",
            out.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let value = run.json();
    let mut keys: Vec<&String> = value.as_object().expect("object").keys().collect();
    keys.sort();
    assert_eq!(keys, ["did", "key_file", "npub"]);
    let secret = support_secret_bytes(fs::read_to_string(&out).expect("read").trim_end());
    assert_no_secrets(&run, &secret);
}

#[test]
fn generate_refuses_to_overwrite_and_leaves_the_file_unchanged() {
    let fx = Fixture::new();
    let before = fs::read(&fx.key_file).expect("read");
    let run = fx.run(
        NOWHERE,
        &[
            "key",
            "generate",
            "--out",
            fx.key_file.to_str().expect("utf8"),
        ],
    );
    assert_eq!(run.code, i32::from(exit::FAILURE));
    assert!(
        run.stderr.contains("already exists"),
        "stderr: {}",
        run.stderr
    );
    assert_eq!(run.stdout, "", "nothing on stdout");
    assert_eq!(fs::read(&fx.key_file).expect("read"), before, "unchanged");
}

#[test]
fn generate_refuses_a_symlink_even_to_a_missing_target() {
    let fx = Fixture::new();
    let target = fx.path("target-does-not-exist");
    let link = fx.path("link.nsec");
    symlink(&target, &link).expect("symlink");
    let run = fx.run(
        NOWHERE,
        &["key", "generate", "--out", link.to_str().expect("utf8")],
    );
    assert_eq!(run.code, i32::from(exit::FAILURE), "stderr: {}", run.stderr);
    assert!(!target.exists(), "the link was not followed");
}

#[test]
fn show_prints_did_and_npub() {
    let fx = Fixture::new();
    let run = fx.run(NOWHERE, &["key", "show"]);
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    let public = key(OPERATOR_SECRET_HEX).public();
    assert_eq!(run.stdout, format!("{public}\n{}\n", public.to_npub()));
}

#[test]
fn show_accepts_key_file_after_the_subcommand() {
    let fx = Fixture::new();
    let run = fx.run_env(
        NOWHERE,
        &[
            "key",
            "show",
            "--key-file",
            fx.key_file.to_str().expect("utf8"),
        ],
        &[("STRATUM_KEY_FILE", "/nonexistent")],
    );
    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
}

#[test]
fn wide_modes_are_refused() {
    for mode in [0o640, 0o604, 0o644, 0o660, 0o666, 0o700 | 0o007] {
        let fx = Fixture::new();
        fs::set_permissions(&fx.key_file, fs::Permissions::from_mode(mode)).expect("chmod");
        let run = fx.run(NOWHERE, &["key", "show"]);
        assert_eq!(run.code, i32::from(exit::FAILURE), "mode {mode:o}");
        assert!(
            run.stderr.contains("wider than 0600"),
            "mode {mode:o}: {}",
            run.stderr
        );
        assert_eq!(run.stdout, "", "nothing on stdout");
    }
}

#[test]
fn narrower_modes_are_accepted() {
    for mode in [0o400, 0o600] {
        let fx = Fixture::new();
        fs::set_permissions(&fx.key_file, fs::Permissions::from_mode(mode)).expect("chmod");
        let run = fx.run(NOWHERE, &["key", "show"]);
        assert_eq!(run.code, 0, "mode {mode:o}: {}", run.stderr);
    }
}

#[test]
fn symlinked_key_files_are_refused() {
    let fx = Fixture::new();
    let link = fx.path("link.nsec");
    symlink(&fx.key_file, &link).expect("symlink");
    let run = fx.run_env(
        NOWHERE,
        &["key", "show"],
        &[("STRATUM_KEY_FILE", link.to_str().expect("utf8"))],
    );
    assert_eq!(run.code, i32::from(exit::FAILURE));
    assert!(
        run.stderr.contains("symbolic link"),
        "stderr: {}",
        run.stderr
    );
}

#[test]
fn malformed_key_files_are_refused_without_echoing_them() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("hex", format!("{OPERATOR_SECRET_HEX}\n").into_bytes()),
        (
            "two lines",
            format!("{}\nx\n", support::nsec(OPERATOR_SECRET_HEX)).into_bytes(),
        ),
        (
            "npub",
            format!("{}\n", key(OPERATOR_SECRET_HEX).public().to_npub()).into_bytes(),
        ),
        (
            "leading space",
            format!(" {}\n", support::nsec(OPERATOR_SECRET_HEX)).into_bytes(),
        ),
        ("binary", vec![0xff, 0xfe, 0x00]),
        ("empty", Vec::new()),
    ];
    for (name, contents) in cases {
        let fx = Fixture::new();
        fs::remove_file(&fx.key_file).expect("remove");
        write_mode(&fx.key_file, &contents, 0o600);
        let run = fx.run(NOWHERE, &["key", "show"]);
        assert_eq!(run.code, i32::from(exit::FAILURE), "{name}: {}", run.stderr);
        assert!(run.stdout.is_empty(), "{name}");
    }
}

#[test]
fn a_missing_key_file_option_is_a_usage_error() {
    let fx = Fixture::new();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stratum"));
    let output = command
        .args(["key", "show"])
        .env_clear()
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(i32::from(exit::USAGE)));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--key-file"));
    drop(fx);
}

#[test]
fn library_round_trip_and_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("k");
    let generated = generate_key_file(&path).expect("generate");
    assert_eq!(
        load_key_file(&path).expect("load").public(),
        generated.public()
    );
    assert!(matches!(
        generate_key_file(&path),
        Err(KeyFileError::File(PrivateFileError::AlreadyExists))
    ));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o620)).expect("chmod");
    assert!(matches!(
        load_key_file(&path),
        Err(KeyFileError::File(PrivateFileError::TooPermissive {
            mode: 0o620
        }))
    ));
    let debug = format!("{:?}", load_key_file(&path));
    assert!(
        !debug.contains("nsec1"),
        "error debug holds no key: {debug}"
    );
}
