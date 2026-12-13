//! The real `stratum-relay` binary: what an operator and `stratum-host.sh
//! check` can ask of it without starting a listener.

use std::process::Command;

#[test]
fn version_prints_the_name_and_the_crate_version_and_exits_zero() {
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-relay"))
        .arg("--version")
        .output()
        .expect("the binary runs");
    assert!(out.status.success(), "exit status {:?}", out.status);
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8"),
        format!("stratum-relay {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(out.stderr.is_empty(), "nothing on stderr");
}

#[test]
fn version_needs_no_listener_arguments() {
    // `--listen`, `--cert` and `--key` are required to serve, never to answer
    // a version query.
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-relay"))
        .arg("-V")
        .output()
        .expect("the binary runs");
    assert!(out.status.success());
}
