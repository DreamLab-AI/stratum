//! `stratum-runner normalise-profile`: `docker inspect` JSON in, the
//! normalised profile out, never `Config.Env` (plan §3.9, risk 1).

use std::io::Write;
use std::process::{Command, Stdio};

const SECRET: &str = "0badc0de0badc0de0badc0de0badc0de0badc0de0badc0de0badc0de0badc0de";

fn run(input: &[u8]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum-runner"))
        .arg("normalise-profile")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("starts");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("writes stdin");
    child.wait_with_output().expect("finishes")
}

#[test]
fn e3b_13_normalise_profile_prints_the_profile_without_the_environment() {
    let inspect = serde_json::json!([{
        "Config": {"User": "65532:65532", "Env": [format!("STRATUM_LEASE_SECRET={SECRET}")],
                   "Labels": {"org.stratum.profile": "job/1"}},
        "HostConfig": {"NetworkMode": "none", "ReadonlyRootfs": true, "Memory": 1024}
    }]);
    let output = run(&serde_json::to_vec(&inspect).expect("json"));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("utf-8");
    let profile: serde_json::Value = serde_json::from_str(&text).expect("JSON out");
    assert_eq!(profile["version"], "job/1", "{text}");
    assert_eq!(profile["user"], "65532:65532", "{text}");
    assert_eq!(profile["memory"], 1024, "{text}");
    assert!(!text.contains(SECRET), "no secret");
    assert!(!text.contains("STRATUM_LEASE_SECRET"), "no environment");
}

#[test]
fn e3b_30_bad_input_fails_without_quoting_it() {
    let input = format!("{{\"Config\": {{\"Env\": [\"STRATUM_LEASE_SECRET={SECRET}\"]");
    let output = run(input.as_bytes());
    assert!(!output.status.success(), "refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains(SECRET),
        "the error does not quote the input: {stderr}"
    );
    assert!(output.stdout.is_empty(), "nothing printed");
}
