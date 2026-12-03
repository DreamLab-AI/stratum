//! E1.12 for the CLI: across every command, successes and failures, human
//! and JSON output, neither stream ever holds the operator secret (hex,
//! nsec, bech32 payload, base64) or the bootstrap token.
//!
//! Every `Fixture::run` in every test file already checks its own output;
//! this file drives a sweep over every command and failure path in one
//! place and asserts the sweep actually ran them.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use serde_json::json;
use support::{captured_count, FakeNode, Fixture, Manifest, Tamper, CLAIM};

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one sweep over every command, so the run count it asserts is meaningful"
)]
fn no_command_ever_prints_the_secret_or_the_token() {
    let fx = Fixture::new();
    let token = fx.token_file.to_str().expect("utf8").to_owned();
    let key_file = fx.key_file.to_str().expect("utf8").to_owned();
    let new_key = fx.path("new.nsec");
    let new_key = new_key.to_str().expect("utf8").to_owned();
    let mut runs = 0usize;

    for json_flag in [false, true] {
        let with = |args: &[&str]| -> Vec<String> {
            let mut all: Vec<String> = Vec::new();
            if json_flag {
                all.push("--json".to_owned());
            }
            all.extend(args.iter().map(|s| (*s).to_owned()));
            all
        };
        let run = |fx: &Fixture, url: &str, args: &[&str]| {
            let args = with(args);
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            fx.run(url, &refs)
        };

        // Setup: refused bodies, lost response and resume, success.
        for tamper in [
            Tamper::OtherClaimant,
            Tamper::OtherNode,
            Tamper::Expired,
            Tamper::ConfigHash,
        ] {
            let node = FakeNode::start();
            node.with(|st| st.tamper = tamper);
            run(
                &fx,
                &node.url(),
                &[
                    "setup",
                    "--token-file",
                    &token,
                    "--yes",
                    "--set",
                    "node.name=a",
                ],
            );
            runs += 1;
        }
        let node = FakeNode::start();
        node.with(|st| st.drop_next_claim_response = true);
        run(
            &fx,
            &node.url(),
            &[
                "setup",
                "--token-file",
                &token,
                "--yes",
                "--set",
                "node.name=a",
            ],
        );
        run(
            &fx,
            &node.url(),
            &["setup", "--token-file", &token, "--yes"],
        );
        runs += 2;
        let node = FakeNode::start();
        node.with(|st| st.token_valid = false);
        run(
            &fx,
            &node.url(),
            &[
                "setup",
                "--token-file",
                &token,
                "--yes",
                "--set",
                "node.name=a",
            ],
        );
        run(
            &fx,
            &node.url(),
            &["setup", "--token-file", &token, "--set", "node.name=a"],
        );
        runs += 2;
        let node = FakeNode::start();
        node.force(CLAIM, 500, r#"{"error":{"code":"internal","message":"x"}}"#);
        run(
            &fx,
            &node.url(),
            &[
                "setup",
                "--token-file",
                &token,
                "--yes",
                "--set",
                "node.name=a",
            ],
        );
        fs::remove_file(fx.path("operator.nsec.setup-resume")).expect("remove resume");
        runs += 1;

        // Every authenticated and unauthenticated command against a bound node.
        let node = FakeNode::start_bound();
        let url = node.url();
        for args in [
            &["status"][..],
            &["key", "show"],
            &["config", "schema"],
            &["config", "show"],
            &["config", "preview", "--set", "node.name=b"],
            &["config", "preview", "--set", "limits.max_body_bytes=0"],
            &["config", "apply", "--set", "node.name=c"],
            &["config", "apply", "--set", "node.name=c", "--yes"],
            &[
                "config",
                "apply",
                "--set",
                "node.name=d",
                "--base-revision",
                "0",
                "--yes",
            ],
            &["audit", "checkpoint"],
            &["backup"],
            &[
                "sign-challenge",
                "--claim-body-file",
                &key_file,
                "--expect-node",
                &support::node_did_text(),
            ],
            &[
                "setup",
                "--token-file",
                &token,
                "--yes",
                "--set",
                "node.name=e",
            ],
        ] {
            run(&fx, &url, args);
            runs += 1;
        }
        for manifest in [Manifest::OtherKey, Manifest::BadSignature] {
            node.with(|st| st.manifest = manifest);
            run(&fx, &url, &["backup"]);
            runs += 1;
        }
        node.with(|st| st.backup_refused = true);
        run(&fx, &url, &["backup"]);
        runs += 1;
        for code in ["unauthorized", "internal", "invalid"] {
            node.force(
                "/api/v1/config",
                400,
                &json!({"error": {"code": code, "message": "m"}}).to_string(),
            );
            run(&fx, &url, &["config", "show"]);
            runs += 1;
        }

        // Unreachable node, bad URL, missing and wide key files.
        run(&fx, "http://127.0.0.1:9", &["config", "show"]);
        run(&fx, "http://192.0.2.1:1", &["status"]);
        runs += 2;
        if !json_flag {
            run(
                &fx,
                "http://127.0.0.1:9",
                &["key", "generate", "--out", &new_key],
            );
            run(
                &fx,
                "http://127.0.0.1:9",
                &["key", "generate", "--out", &new_key],
            );
            runs += 2;
        }
    }

    let wide = Fixture::new();
    fs::set_permissions(&wide.key_file, fs::Permissions::from_mode(0o644)).expect("chmod");
    let node = FakeNode::start_bound();
    for args in [&["key", "show"][..], &["config", "show"], &["backup"]] {
        wide.run(&node.url(), args);
        runs += 1;
    }

    assert!(runs >= 60, "the sweep ran {runs} commands");
    assert!(
        captured_count() >= runs,
        "every run was captured and checked"
    );
}

#[test]
fn debug_output_of_library_types_holds_no_secret() {
    let fx = Fixture::new();
    let token = stratum_node_cli::BootstrapToken::read_file(&fx.token_file).expect("token");
    let debug = format!("{token:?}");
    assert!(!debug.contains(support::TOKEN), "{debug}");
    let key = stratum_node_cli::load_key_file(&fx.key_file).expect("key");
    let debug = format!("{key:?}");
    for form in support::secret_forms(support::OPERATOR_SECRET_HEX) {
        assert!(!debug.contains(&form), "{debug}");
    }
}
