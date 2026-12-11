//! Step 4f, slice 2, the node-core cases: SJ45 (the manifest's `secrets`)
//! and SJ47 (the check of the signer's recipient).

use serde_json::{json, Value};
use stratum_node_core::{
    is_valid_secret_name, verify_secret_recipient, DidNostr, JobCeilings, ManifestRule,
    NostrSecretKey, SecretRecipientError, UnixTime, UnsignedEvent, ValidManifest,
    MAX_MANIFEST_SECRETS, SECRET_RECIPIENT_DOMAIN, SECRET_RECIPIENT_FRESH_SECS,
    SECRET_RECIPIENT_KIND,
};

fn base() -> Value {
    json!({
        "name": "report",
        "version": "1.0.0",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]}
        ],
        "workspace": "none",
        "max_body_bytes": 65536
    })
}

fn with_secrets(secrets: &Value) -> Value {
    let mut m = base();
    m["secrets"] = secrets.clone();
    m
}

fn refused(manifest: &Value) -> (ManifestRule, String) {
    let err = ValidManifest::from_value(manifest, &JobCeilings::DEFAULT).expect_err("refused");
    (err.rule(), err.field().to_owned())
}

#[test]
fn sj45_a_manifest_may_declare_up_to_eight_secrets_and_serialises_them_after_schedule() {
    let secrets = json!([
        {"name": "api_token", "required": true, "description": "the report API"},
        {"name": "extra"}
    ]);
    let valid =
        ValidManifest::from_value(&with_secrets(&secrets), &JobCeilings::DEFAULT).expect("valid");
    let declared = &valid.manifest().secrets;
    assert_eq!(declared.len(), 2);
    assert!(declared[0].required);
    assert!(!declared[1].required, "required defaults to false");
    assert!(
        valid.to_json().ends_with(
            r#","secrets":[{"name":"api_token","required":true,"description":"the report API"},{"name":"extra","required":false}]}"#
        ),
        "{}",
        valid.to_json()
    );
    let back =
        ValidManifest::parse(valid.to_json().as_bytes(), &JobCeilings::DEFAULT).expect("parses");
    assert_eq!(back, valid, "round trip");

    let eight: Vec<Value> = (0..MAX_MANIFEST_SECRETS)
        .map(|i| json!({"name": format!("s{i}")}))
        .collect();
    ValidManifest::from_value(&with_secrets(&Value::Array(eight)), &JobCeilings::DEFAULT)
        .expect("eight are allowed");
}

#[test]
fn sj45_a_manifest_without_secrets_serialises_without_the_member() {
    let valid = ValidManifest::from_value(&base(), &JobCeilings::DEFAULT).expect("valid");
    assert_eq!(valid.manifest().secrets.len(), 0);
    assert!(!valid.to_json().contains("secrets"), "{}", valid.to_json());
    let empty = ValidManifest::from_value(&with_secrets(&json!([])), &JobCeilings::DEFAULT)
        .expect("an empty list is valid");
    assert_eq!(empty.to_json(), valid.to_json(), "and is the same manifest");
}

#[test]
fn sj45_refusals_name_their_rule_and_member() {
    let nine: Vec<Value> = (0..=MAX_MANIFEST_SECRETS)
        .map(|i| json!({"name": format!("s{i}")}))
        .collect();
    let cases: Vec<(Value, ManifestRule, &str)> = vec![
        (Value::Array(nine), ManifestRule::Secrets, "secrets"),
        (json!({"name": "a"}), ManifestRule::WrongType, "secrets"),
        (
            json!([{"name": "Api"}]),
            ManifestRule::Secrets,
            "secrets[0].name",
        ),
        (
            json!([{"name": "1a"}]),
            ManifestRule::Secrets,
            "secrets[0].name",
        ),
        (
            json!([{"name": ""}]),
            ManifestRule::Secrets,
            "secrets[0].name",
        ),
        (
            json!([{"name": "../etc"}]),
            ManifestRule::Secrets,
            "secrets[0].name",
        ),
        (
            json!([{"name": "a".repeat(33)}]),
            ManifestRule::Secrets,
            "secrets[0].name",
        ),
        (
            json!([{"name": "a"}, {"name": "a"}]),
            ManifestRule::Secrets,
            "secrets[1].name",
        ),
        (json!([{}]), ManifestRule::MissingMember, "secrets[0].name"),
        (
            json!([{"name": 7}]),
            ManifestRule::WrongType,
            "secrets[0].name",
        ),
        (
            json!([{"name": "a", "required": "yes"}]),
            ManifestRule::WrongType,
            "secrets[0].required",
        ),
        (
            json!([{"name": "a", "value": "x"}]),
            ManifestRule::UnknownMember,
            "secrets[0].value",
        ),
        (
            json!([{"name": "a", "description": "x".repeat(201)}]),
            ManifestRule::Secrets,
            "secrets[0].description",
        ),
        (
            json!([{"name": "a", "description": "two\nlines"}]),
            ManifestRule::Secrets,
            "secrets[0].description",
        ),
        (json!(["a"]), ManifestRule::WrongType, "secrets[0]"),
    ];
    for (secrets, rule, field) in cases {
        assert_eq!(
            refused(&with_secrets(&secrets)),
            (rule, field.to_owned()),
            "{secrets}"
        );
    }
}

#[test]
fn sj45_the_name_grammar_is_the_one_the_signer_uses_for_a_file_name() {
    for good in ["a", "api_token", "k9", &"z".repeat(32)] {
        assert!(is_valid_secret_name(good), "{good}");
    }
    for bad in [
        "",
        "A",
        "9",
        "_a",
        "a-b",
        "a.b",
        "a/b",
        "a b",
        "é",
        "a\0",
        &"z".repeat(33),
    ] {
        assert!(!is_valid_secret_name(bad), "{bad:?}");
    }
}

/// The verifier's clock: the events below are signed at 1,700,000,000.
const NOW: UnixTime = UnixTime::from_secs(1_700_000_000);

fn recipient_event(
    key: &NostrSecretKey,
    kind: u16,
    tags: &[[&str; 2]],
    content: &str,
) -> stratum_node_core::SignedEvent {
    let mut event =
        UnsignedEvent::new(kind, UnixTime::from_secs(1_700_000_000)).with_content(content);
    for tag in tags {
        event = event.with_tag(*tag);
    }
    key.sign_event(&event, &[1; 32]).expect("signs")
}

#[test]
fn sj47_the_recipient_check_accepts_only_the_nodes_post_quantum_recipient() {
    let node = NostrSecretKey::from_hex(&"07".repeat(32)).expect("key");
    let other = NostrSecretKey::from_hex(&"08".repeat(32)).expect("key");
    let node_did: DidNostr = node.public();
    let domain = [["d", SECRET_RECIPIENT_DOMAIN]];
    let recipient = "age1pq1qqqqqqqq";

    let good = recipient_event(&node, SECRET_RECIPIENT_KIND, &domain, recipient);
    assert_eq!(
        verify_secret_recipient(&good, &node_did, NOW),
        Ok(recipient)
    );

    let by_other = recipient_event(&other, SECRET_RECIPIENT_KIND, &domain, recipient);
    assert_eq!(
        verify_secret_recipient(&by_other, &node_did, NOW),
        Err(SecretRecipientError::WrongSigner)
    );
    let wrong_kind = recipient_event(&node, 1, &domain, recipient);
    assert_eq!(
        verify_secret_recipient(&wrong_kind, &node_did, NOW),
        Err(SecretRecipientError::WrongPurpose)
    );
    // The node's other purposes use other domain tags and must not pass.
    let backup = recipient_event(
        &node,
        SECRET_RECIPIENT_KIND,
        &[["d", "stratum/backup-manifest/v1"]],
        recipient,
    );
    assert_eq!(
        verify_secret_recipient(&backup, &node_did, NOW),
        Err(SecretRecipientError::WrongPurpose)
    );
    let extra_tag = recipient_event(
        &node,
        SECRET_RECIPIENT_KIND,
        &[["d", SECRET_RECIPIENT_DOMAIN], ["x", "y"]],
        recipient,
    );
    assert_eq!(
        verify_secret_recipient(&extra_tag, &node_did, NOW),
        Err(SecretRecipientError::WrongPurpose)
    );
    for content in [
        "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa",
        "",
        "age1pq1 qq",
        "age1pq1qq\n",
    ] {
        let event = recipient_event(&node, SECRET_RECIPIENT_KIND, &domain, content);
        assert_eq!(
            verify_secret_recipient(&event, &node_did, NOW),
            Err(SecretRecipientError::NotPostQuantum),
            "{content:?}"
        );
    }
}

#[test]
fn sj74_a_recipient_signed_more_than_300_seconds_from_the_clock_is_stale() {
    let node = NostrSecretKey::from_hex(&"07".repeat(32)).expect("key");
    let node_did: DidNostr = node.public();
    let event = recipient_event(
        &node,
        SECRET_RECIPIENT_KIND,
        &[["d", SECRET_RECIPIENT_DOMAIN]],
        "age1pq1qqqqqqqq",
    );
    assert_eq!(SECRET_RECIPIENT_FRESH_SECS, 300);
    let at = |secs: u64| verify_secret_recipient(&event, &node_did, UnixTime::from_secs(secs));
    assert_eq!(at(1_700_000_300), Ok("age1pq1qqqqqqqq"), "300 s later");
    assert_eq!(at(1_699_999_700), Ok("age1pq1qqqqqqqq"), "300 s earlier");
    assert_eq!(at(1_700_000_301), Err(SecretRecipientError::Stale));
    assert_eq!(at(1_699_999_699), Err(SecretRecipientError::Stale));
    assert_eq!(at(0), Err(SecretRecipientError::Stale));
}
