//! TU7: the exact bytes the eight read-only views write, in text and in
//! JSON, for fixed node responses that include hostile text. The existing
//! tests mostly assert with `contains`; these pin whole outputs, so the split
//! of each command into a data function and a renderer cannot change one byte.
//!
//! The expected outputs live in `tests/golden/`. They were recorded from the
//! commands before the split (`STRATUM_BLESS=1` rewrites them; a reviewer
//! should read any change to them as a change of CLI behaviour).

mod support;

use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::json;
use support::{lifecycle_member, FakeNode, Fixture, Run};

const MEMBERS: &str = "/api/v1/members";
const INVITATIONS: &str = "/api/v1/invitations";
const BACKUPS: &str = "/api/v1/backups";
const PEERS: &str = "/api/v1/federation/peers";
const SLOTS: &str = "/api/v1/workspace/slots";

/// Shows a raw bidirectional control as `<U+202E>`, a marker that
/// `sanitize` never produces (it writes `\u{202e}`), so a golden file
/// holds no character that hides how it reads and can still tell an escaped
/// control from one that leaked through raw.
fn visible(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                format!("<U+{:04X}>", u32::from(c))
            }
            other => other.to_string(),
        })
        .collect()
}

/// Whether rendered text is what a golden file records.
fn same(actual: &str, recorded: &str) -> bool {
    visible(actual) == recorded
}

#[test]
fn a_raw_bidirectional_control_does_not_match_its_escaped_form() {
    let escaped = "last error: pod\\u{202e}x\n";
    let raw = "last error: pod\u{202e}x\n";
    assert!(same(escaped, escaped), "the escaped form matches itself");
    assert!(
        !same(raw, escaped),
        "a raw control must fail against the escaped form"
    );
    assert!(same(raw, "last error: pod<U+202E>x\n"));
    assert!(!same(escaped, "last error: pod<U+202E>x\n"));
}

/// Compares a run against its recorded golden file, or records it.
fn golden(name: &str, run: &Run) {
    let mut text = String::new();
    writeln!(text, "exit: {}", run.code).expect("string");
    writeln!(
        text,
        "--- stdout ---\n{}--- stderr ---\n{}",
        run.stdout, run.stderr
    )
    .expect("string");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"));
    if std::env::var_os("STRATUM_BLESS").is_some() {
        std::fs::write(&path, visible(&text)).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{}: {err}; run with STRATUM_BLESS=1", path.display()));
    assert!(same(&text, &expected), "{name} changed:\n{text}");
}

/// Runs `args` in text and in `--json`, recording both.
fn both(fx: &Fixture, node: &FakeNode, name: &str, args: &[&str]) {
    golden(&format!("{name}-text"), &fx.run(&node.url(), args));
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(args);
    golden(&format!("{name}-json"), &fx.run(&node.url(), &json_args));
}

/// Whether the node reports a restore hold.
#[derive(Clone, Copy)]
enum Hold {
    Held,
    Free,
}

fn readyz(node: &FakeNode, status: &str, hold: Hold, hash: Option<&str>) -> String {
    json!({
        "status": status, "version": "0.1.0-alpha.\u{1b}[31m1", "image_digests": null,
        "head_revision": 4, "active_revision": 3, "public_config_hash": hash,
        "node_did": node.did(), "api_version": 1, "restored": matches!(hold, Hold::Held),
        "build": "extra member the client does not name",
    })
    .to_string()
}

#[test]
fn tu7_status_is_unchanged_in_every_state() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let hash = "cd".repeat(32);
    for (name, status, http, hold, hash) in [
        (
            "status-ready",
            "ready",
            200,
            Hold::Free,
            Some(hash.as_str()),
        ),
        ("status-unconfigured", "unconfigured", 200, Hold::Free, None),
        ("status-degraded", "degraded", 503, Hold::Free, None),
        ("status-held", "ready", 200, Hold::Held, None),
    ] {
        node.force("/readyz", http, &readyz(&node, status, hold, hash));
        both(&fx, &node, name, &["status"]);
    }
    node.force("/readyz", 200, &readyz(&node, "booting", Hold::Free, None));
    both(&fx, &node, "status-unknown", &["status"]);
}

#[test]
fn tu7_member_list_and_show_are_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = support::key("11".repeat(32).as_str()).public();
    let mut failing = lifecycle_member(did, "suspended");
    failing["last_error"] = json!("pod\u{1b}[2Jserver said no\u{202e}");
    failing["pod_url"] = json!("https://stratum.test/\u{1b}]8;;x\u{7}pods/");
    let mut never = lifecycle_member(did, "reserved");
    never["activated_at"] = json!(null);
    node.force(
        MEMBERS,
        200,
        &json!({"capacity": 8, "used": 2, "members": [failing.clone(), never]}).to_string(),
    );
    both(&fx, &node, "member-list", &["member", "list"]);
    node.force(MEMBERS, 200, r#"{"capacity":8,"used":0,"members":[]}"#);
    both(&fx, &node, "member-list-empty", &["member", "list"]);
    let mut shown = json!({
        "did": did, "state": "suspended", "generation": 2, "suspension": 1,
        "reserved_at": 1_700_000_000, "provisioned_at": 1_700_000_010,
        "activated_at": 1_700_000_020, "suspended_at": 1_700_000_900,
        "cancelled_at": null, "removed_at": null, "enforcement": "enforced",
        "over_quota": true, "pod_bytes": 4096, "measured_at": 1_700_000_600,
        "measurement_ms": 12, "purge_not_before": null, "archive": null,
    });
    node.force(
        &format!("{MEMBERS}/{}", did.to_hex()),
        200,
        &shown.to_string(),
    );
    both(
        &fx,
        &node,
        "member-show",
        &["member", "show", &did.to_string()],
    );
    shown["state"] = json!("removed");
    shown["removed_at"] = json!(1_700_001_000);
    shown["enforcement"] = json!(null);
    shown["purge_not_before"] = json!(1_700_900_000);
    node.force(
        &format!("{MEMBERS}/{}", did.to_hex()),
        200,
        &shown.to_string(),
    );
    both(
        &fx,
        &node,
        "member-show-removed",
        &["member", "show", &did.to_string()],
    );
}

#[test]
fn tu7_invitation_list_is_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = support::key("11".repeat(32).as_str()).public();
    node.force(
        INVITATIONS,
        200,
        &json!({"invitations": [
            {"invitation": "0102030405060708090a0b0c0d0e0f10", "subject": did,
             "state": "issued", "issued_at": 1_700_000_000, "expires_at": 1_700_086_400},
            {"invitation": "1102030405060708090a0b0c0d0e0f10", "subject": did,
             "state": "us\u{1b}[0med", "issued_at": 1, "expires_at": 2},
        ]})
        .to_string(),
    );
    both(&fx, &node, "invite-list", &["invite", "list"]);
    node.force(INVITATIONS, 200, r#"{"invitations":[]}"#);
    both(&fx, &node, "invite-list-empty", &["invite", "list"]);
}

#[test]
fn tu7_backup_list_is_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.force(
        BACKUPS,
        200,
        &json!({"backups": [
            {"name": "backup-1700000000-deadbeef", "created_at": 1_700_000_000_u64,
             "format_version": 3, "audit_checkpoint": format!("7:{}", "ab".repeat(32)),
             "size_bytes": 12_345_u64, "manifest_verifies": true},
            {"name": "backup-1600000000-cafe\u{1b}[1mbabe", "created_at": 1_600_000_000_u64,
             "format_version": null, "audit_checkpoint": null, "size_bytes": null,
             "manifest_verifies": false},
        ]})
        .to_string(),
    );
    both(&fx, &node, "backup-list", &["backup", "list"]);
    node.force(BACKUPS, 200, r#"{"backups":[]}"#);
    both(&fx, &node, "backup-list-empty", &["backup", "list"]);
}

#[test]
fn tu7_federation_peer_list_is_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let peer = support::key("22".repeat(32).as_str()).public();
    node.force(
        PEERS,
        200,
        &json!({"egress_enabled": true, "peers": [
            {"peer": peer, "relay_url": "wss://relay.example/\u{1b}[7m", "directions": "both",
             "allowed_kinds": [14, 1059], "state": "trusted", "updated_at": 1_700_000_000},
        ]})
        .to_string(),
    );
    both(&fx, &node, "peer-list", &["federation", "peer", "list"]);
    node.force(PEERS, 200, r#"{"egress_enabled":false,"peers":[]}"#);
    both(
        &fx,
        &node,
        "peer-list-empty",
        &["federation", "peer", "list"],
    );
}

#[test]
fn tu7_workspace_list_is_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let owner = support::key("11".repeat(32).as_str()).public();
    node.force(
        SLOTS,
        200,
        &json!({"slots": [
            {"slot": "slot0", "state": "assigned", "owner": owner, "generation": 3,
             "total_bytes": 1_182_793_728_u64, "usable_bytes": 1_000_000_u64,
             "wipe_begun": false, "quarantine": null,
             "runner": {"marker": {"owner": owner.to_hex(), "generation": 3},
                        "wiping": true, "problem": null}},
            {"slot": "slot2", "state": "quarantined", "owner": null, "generation": null,
             "total_bytes": null, "usable_bytes": null, "wipe_begun": false,
             "quarantine": {"cause": "marker\u{1b}[0m_on_free_slot",
                            "marker": {"owner": owner.to_hex(), "generation": 2}},
             "runner": {"marker": null, "wiping": false, "problem": "not_mounted"}},
            {"slot": "slot3", "state": "wipe_pending", "owner": owner, "generation": 1,
             "total_bytes": null, "usable_bytes": null, "wipe_begun": true,
             "quarantine": null, "runner": null},
        ]})
        .to_string(),
    );
    both(&fx, &node, "workspace-list", &["workspace", "list"]);
    node.force(SLOTS, 200, r#"{"slots":[]}"#);
    both(&fx, &node, "workspace-list-empty", &["workspace", "list"]);
}

#[test]
fn tu7_list_views_fail_the_same_way() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let error = |code: &str, message: &str| {
        json!({"error": {"code": code, "message": message}}).to_string()
    };
    node.force(MEMBERS, 401, &error("unauthorized", "no valid signature"));
    both(&fx, &node, "member-list-401", &["member", "list"]);
    node.force(INVITATIONS, 500, &error("internal", "boom\u{1b}[31m"));
    both(&fx, &node, "invite-list-500", &["invite", "list"]);
    node.force(PEERS, 200, "not json");
    both(
        &fx,
        &node,
        "peer-list-garbled",
        &["federation", "peer", "list"],
    );
    node.force(BACKUPS, 200, r#"{"backups":[{"name":"x"}]}"#);
    both(&fx, &node, "backup-list-contract", &["backup", "list"]);
}

#[test]
fn tu7_a_missing_key_file_fails_before_the_node_is_asked() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    for (name, args) in [
        ("member-list-no-key", vec!["member", "list"]),
        ("audit-checkpoint-no-key", vec!["audit", "checkpoint"]),
        ("workspace-list-no-key", vec!["workspace", "list"]),
    ] {
        golden(&format!("{name}-text"), &fx.run_no_key(&node.url(), &args));
    }
    // A key file that is not there: the same words, naming the path.
    let missing = fx.dir.path().join("absent.nsec");
    let run = fx.run_env(
        &node.url(),
        &["member", "list"],
        &[("STRATUM_KEY_FILE", missing.to_str().expect("utf8"))],
    );
    assert_ne!(run.code, 0);
}

#[test]
fn tu7_member_show_writes_hostile_text_as_escapes() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let did = support::key("11".repeat(32).as_str()).public();
    let shown = json!({
        "did": did, "state": "suspended", "generation": 2, "suspension": 1,
        "reserved_at": 1_700_000_000, "provisioned_at": 1_700_000_010,
        "activated_at": 1_700_000_020, "suspended_at": 1_700_000_900,
        "cancelled_at": null, "removed_at": null, "enforcement": "enforced",
        "over_quota": false, "pod_bytes": null, "measured_at": null,
        "measurement_ms": null, "purge_not_before": null, "archive": null,
        "workspace": {"slot": "slot\u{1b}[2J\u{202e}0", "state": "assigned", "usable_bytes": null},
    });
    node.force(
        &format!("{MEMBERS}/{}", did.to_hex()),
        200,
        &shown.to_string(),
    );
    both(
        &fx,
        &node,
        "member-show-hostile",
        &["member", "show", &did.to_string()],
    );
}

#[test]
fn tu7_audit_checkpoint_is_unchanged() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    both(&fx, &node, "audit-checkpoint", &["audit", "checkpoint"]);
    let tail = "ab".repeat(32);
    node.force(
        "/api/v1/audit/checkpoint",
        200,
        &json!({"sequence": 5, "tail_hash": tail, "checkpoint": "6:wrong", "node_did": node.did()})
            .to_string(),
    );
    both(
        &fx,
        &node,
        "audit-checkpoint-mismatch",
        &["audit", "checkpoint"],
    );
}
