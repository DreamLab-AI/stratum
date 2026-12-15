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

#[test]
fn g3a_the_claim_cannot_be_combined_with_a_preflight_only_run() {
    // `--preflight-only` means nothing past preflight runs: the claim starts the
    // node and asks it for a challenge, so the two are refused together, by the
    // parser, before anything is read.
    let out = Command::new(env!("CARGO_BIN_EXE_stratum-deploy"))
        .args(["--instance", "forum", "--preflight-only", "--claim"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot be used with"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ------------------------------------------------ `check-node` (post-merge F1)

fn did() -> String {
    format!("did:nostr:{}", "02".repeat(32))
}

fn check_node(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stratum-deploy"))
        .arg("check-node")
        .args(args)
        .output()
        .expect("the binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn f1_check_node_is_dispatched_before_the_root_guard_and_the_instance_option() {
    // No `--instance`, no root: the subcommand still runs, and its own missing
    // option is the parser's usage error. An unknown subcommand would also exit
    // 2 (and a host without the command does), so the status must be 12 and the
    // message must name the subcommand's option, not the subcommand.
    let out = check_node(&[]);
    assert_eq!(out.status.code(), Some(12), "{out:?}");
    assert_eq!(text(&out.stdout), "");
    let err = text(&out.stderr);
    assert!(err.contains("--admin-port"), "{err}");
    assert!(!err.contains("unrecognized subcommand"), "{err}");
}

#[test]
fn f1_check_node_refuses_an_account_that_is_not_an_unprivileged_account_with_status_10() {
    for account in ["root", "no-such-account-for-this-test"] {
        let out = check_node(&[
            "--admin-port",
            "7468",
            "--account",
            account,
            "--expect-node",
            &did(),
        ]);
        assert_eq!(out.status.code(), Some(10), "{account}: {out:?}");
        assert!(
            out.stdout.is_empty(),
            "{account}: nothing is printed on a refusal"
        );
        assert_ne!(text(&out.stderr), "");
    }
}

#[test]
fn f1_check_node_reports_status_11_when_nothing_answers_the_port() {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    if !passwd.lines().any(|l| l.starts_with("nobody:")) {
        println!("skipped: no `nobody` account on this machine");
        return;
    }
    // A port that was free a moment ago has no listener.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let out = check_node(&[
        "--admin-port",
        &port,
        "--account",
        "nobody",
        "--expect-node",
        &did(),
    ]);
    assert_eq!(out.status.code(), Some(11), "{out:?}");
    assert_eq!(text(&out.stdout), "");
}

#[test]
fn f1_check_node_never_echoes_a_secret_shaped_argument() {
    let secret = "nsec1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq";
    let out = check_node(&[
        "--admin-port",
        "7468",
        "--account",
        "x",
        "--expect-node",
        secret,
    ]);
    assert_eq!(out.status.code(), Some(12));
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!all.contains(secret), "{all}");
}
