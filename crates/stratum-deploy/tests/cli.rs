//! The binary's argument handling: a secret-shaped argument is never echoed,
//! not even by the parser's own error message. Nothing here reads the host.

use std::process::Command;

#[test]
fn n13_a_stray_secret_shaped_argument_is_not_echoed_by_the_parser() {
    let secret = "nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-deploy"))
        .args(["--instance", "forum", secret])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!all.contains("nsec1") && !all.contains(secret), "{all}");
    assert!(all.contains("looks like a secret key"), "{all}");
}

#[test]
fn n13_an_ordinary_parse_error_is_still_explained() {
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-deploy"))
        .args(["--instance", "forum", "stray"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("stray"));
}
