//! The public view, its canonical encoding and its hash.

mod common;

use common::pq;
use stratum_node_config::{preview, schema, Change, ConfigDocument, Value};

fn seed_doc() -> ConfigDocument {
    ConfigDocument::parse(&schema().seed_text()).expect("seed validates")
}

fn edited(changes: &[Change]) -> ConfigDocument {
    preview(&schema().seed_text(), changes)
        .expect("preview")
        .into_document()
        .expect("valid edit")
}

#[test]
fn canonical_text_of_the_defaults_is_pinned() {
    assert_eq!(
        seed_doc().public_config().canonical_text(),
        "schema_version = 1
backup.age_recipients = []
egress.actuation_enabled = false
egress.external_enabled = false
egress.lan_cidrs = []
egress.lan_enabled = false
federation.egress_enabled = false
limits.admission_requests_per_minute = 30
limits.egress_bytes_per_lease = 268435456
limits.egress_bytes_per_tenant_day = 1073741824
limits.installations_per_tenant = 16
limits.job_max_cpus = 4
limits.job_max_memory_bytes = 4294967296
limits.job_max_pids = 512
limits.job_max_timeout_secs = 3600
limits.job_max_tmp_bytes = 1073741824
limits.job_min_interval_secs = 300
limits.max_body_bytes = 262144
limits.max_outstanding_challenges = 16
limits.max_pod_body_bytes = 16777216
limits.min_pod_free_bytes = 1073741824
limits.pod_bytes_per_tenant = 10737418240
limits.workspace_bytes_per_tenant = 10737418240
listen.address = \"127.0.0.1:7460\"
membership.invitation_ttl_secs = 604800
membership.invitations_enabled = true
membership.max_tenants = 8
membership.removal_grace_days = 30
membership.steward_invitation_ttl_secs = 86400
membership.stewards = []
node.browser_origins = []
node.canonical_origin = \"\"
node.name = \"stratum\"
node.session_browser_origins = []
runner.max_concurrent_jobs = 4
runner.max_concurrent_jobs_per_tenant = 2
storage.backup_dir = \"/var/lib/stratum/backups\"
storage.state_dir = \"/var/lib/stratum/state\"
",
        "canonical text"
    );
}

#[test]
fn canonical_text_is_valid_toml() {
    let text = edited(&[
        Change::new("node.name", "quote \" and \\ and é"),
        Change::new("backup.age_recipients", Value::from(&[pq(0), pq(1)][..])),
    ])
    .public_config()
    .canonical_text();
    let parsed: toml_edit::DocumentMut = text.parse().expect("canonical text parses as toml");
    assert_eq!(
        parsed["node"]["name"].as_str(),
        Some("quote \" and \\ and é"),
        "string round-trips through the canonical encoding"
    );
}

#[test]
fn public_hash_of_the_defaults_is_pinned() {
    let doc = seed_doc();
    let hash = doc.public_hash();
    assert_eq!(hash.to_hex().len(), 64, "hex length");
    assert_eq!(hash.to_string(), hash.to_hex(), "display is hex");
    // Pinned so an accidental change to the encoding is caught; a deliberate
    // change must bump PUBLIC_HASH_VERSION. The value was computed outside
    // this crate by piping the documented prefix line and the canonical text
    // from `canonical_text_of_the_defaults_is_pinned` through `sha256sum`.
    assert_eq!(
        hash.to_hex(),
        PINNED_DEFAULT_HASH,
        "default public hash changed"
    );
    let json = serde_json::to_value(hash).expect("serialises");
    assert_eq!(
        json,
        serde_json::json!(hash.to_hex()),
        "hash serialises as hex"
    );
}

const PINNED_DEFAULT_HASH: &str =
    "d4d604982a593c03afc1ae2c515504c34c1df7288b02066cda4c8631e844947c";

#[test]
fn secret_reference_is_excluded_from_view_and_hash() {
    let a = edited(&[Change::new("secrets.pod_admin_key_ref", "keystore:one")]);
    let b = edited(&[Change::new("secrets.pod_admin_key_ref", "keystore:two")]);
    assert_eq!(a.public_hash(), seed_doc().public_hash(), "set vs empty");
    assert_eq!(a.public_hash(), b.public_hash(), "one vs two");
    assert_eq!(
        a.public_config().get("secrets.pod_admin_key_ref"),
        None,
        "absent"
    );
    assert!(
        !a.public_config().canonical_text().contains("keystore"),
        "not in canonical text"
    );
    let json = serde_json::to_value(a.public_config()).expect("serialises");
    assert!(!json.to_string().contains("keystore"), "not in json");
    assert_eq!(json["schema_version"], 1, "json carries the schema version");
    assert_eq!(json["listen.address"], "127.0.0.1:7460", "dotted keys");
    assert_eq!(
        a.public_config().len(),
        schema().fields().filter(|f| !f.is_secret_ref()).count(),
        "every other field present"
    );
}

#[test]
fn changing_any_public_field_changes_the_hash() {
    let base = seed_doc().public_hash();
    let changes = [
        Change::new("node.name", "other"),
        Change::new("node.canonical_origin", "https://pod.example.org"),
        Change::new("listen.address", "127.0.0.1:7461"),
        Change::new("storage.state_dir", "/srv/state"),
        Change::new("storage.backup_dir", "/srv/backups"),
        Change::new("backup.age_recipients", Value::from(&[pq(0)][..])),
        Change::new("federation.egress_enabled", true),
        Change::new("limits.max_body_bytes", 1024),
        Change::new("limits.max_outstanding_challenges", 1),
        Change::new("membership.max_tenants", 9),
        Change::new("membership.invitations_enabled", false),
        Change::new("membership.invitation_ttl_secs", 60),
        Change::new("limits.max_pod_body_bytes", 1024),
        Change::new("limits.admission_requests_per_minute", 31),
        Change::new("limits.min_pod_free_bytes", 0),
        Change::new("membership.removal_grace_days", 0),
        Change::new("limits.pod_bytes_per_tenant", 0),
        Change::new("limits.job_max_cpus", 2),
        Change::new("limits.job_max_memory_bytes", 1_073_741_824),
        Change::new("limits.job_max_pids", 256),
        Change::new("limits.job_max_tmp_bytes", 268_435_456),
        Change::new("limits.job_max_timeout_secs", 1800),
        Change::new("runner.max_concurrent_jobs", 1),
        Change::new("limits.workspace_bytes_per_tenant", 1_073_741_824),
        Change::new("limits.installations_per_tenant", 4),
        Change::new("limits.job_min_interval_secs", 3600),
        Change::new("runner.max_concurrent_jobs_per_tenant", 1),
        Change::new("egress.external_enabled", true),
        Change::new("egress.lan_enabled", true),
        Change::new("egress.actuation_enabled", true),
        Change::new(
            "egress.lan_cidrs",
            Value::from(vec!["192.168.10.0/24".to_owned()]),
        ),
        Change::new("limits.egress_bytes_per_lease", 1_048_576),
        Change::new("limits.egress_bytes_per_tenant_day", 2_097_152),
        Change::new("membership.steward_invitation_ttl_secs", 3600),
        Change::new(
            "membership.stewards",
            Value::from(vec![
                "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798".to_owned(),
            ]),
        ),
        Change::new(
            "node.browser_origins",
            Value::from(vec!["https://forum.example".to_owned()]),
        ),
        Change::new(
            "node.session_browser_origins",
            Value::from(vec!["https://forum.example".to_owned()]),
        ),
    ];
    let public_fields = schema().fields().filter(|f| !f.is_secret_ref()).count();
    assert_eq!(changes.len(), public_fields, "one change per public field");
    let mut seen = vec![base];
    for change in changes {
        let hash = edited(std::slice::from_ref(&change)).public_hash();
        assert!(!seen.contains(&hash), "{change:?} must give a new hash");
        seen.push(hash);
    }
}

#[test]
fn hash_depends_on_effective_values_not_text() {
    let explicit = seed_doc();
    let implicit = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    let reordered = ConfigDocument::parse(
        "schema_version = 1\n[limits]\nmax_outstanding_challenges = 16\n# c\n[node]\nname = \"stratum\"\n",
    )
    .expect("reordered");
    assert_eq!(
        explicit.public_hash(),
        implicit.public_hash(),
        "defaults filled"
    );
    assert_eq!(
        explicit.public_hash(),
        reordered.public_hash(),
        "layout ignored"
    );
}

#[test]
fn encoding_is_injective_across_delimiters() {
    // A list element holding the delimiter must not encode like two
    // elements. No valid recipient can contain a quote, so this is checked on
    // the canonical value encoding the public text is built from.
    assert_ne!(
        Value::from(&["a\", \"b"][..]).to_string(),
        Value::from(&["a", "b"][..]).to_string(),
        "list delimiter inside an element"
    );
    // Values that would collide under a naive `path=value` or comma-joined
    // encoding must hash differently.
    let pairs = [
        (
            vec![Change::new(
                "backup.age_recipients",
                Value::from(&[pq(0), pq(1)][..]),
            )],
            vec![Change::new(
                "backup.age_recipients",
                Value::from(&[pq(1), pq(0)][..]),
            )],
        ),
        (
            vec![Change::new(
                "backup.age_recipients",
                Value::from(&[pq(0)][..]),
            )],
            vec![Change::new(
                "backup.age_recipients",
                Value::from(&[pq(0), pq(0)][..]),
            )],
        ),
        (
            vec![Change::new("node.name", "a\" node.name = \"b")],
            vec![Change::new("node.name", "a")],
        ),
        (
            vec![Change::new("node.name", "x\\")],
            vec![Change::new("node.name", "x\\\\")],
        ),
    ];
    for (left, right) in pairs {
        let l = edited(&left);
        let r = edited(&right);
        assert_ne!(
            l.public_config().canonical_text(),
            r.public_config().canonical_text(),
            "{left:?} vs {right:?}"
        );
        assert_ne!(l.public_hash(), r.public_hash(), "{left:?} vs {right:?}");
    }
}
