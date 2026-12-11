//! One test per validation rule and per error path of `ConfigDocument::parse`.

mod common;

use common::{pq, CLASSICAL_RECIPIENT};
use stratum_node_config::{ConfigDocument, ValidationError, ValidationErrorKind as Kind};

/// Parses `body` after a valid `schema_version` line and returns the errors.
fn errors_for(body: &str) -> Vec<ValidationError> {
    let text = format!("schema_version = 1\n{body}");
    match ConfigDocument::parse(&text) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.into_vec(),
    }
}

/// Asserts `body` yields exactly one error with this path and kind, and
/// returns its message.
fn single(body: &str, path: &str, kind: Kind) -> String {
    let errors = errors_for(body);
    assert_eq!(
        errors.len(),
        1,
        "expected one error for {body:?}, got {errors:?}"
    );
    let e = &errors[0];
    assert_eq!(e.path(), Some(path), "path for {body:?}");
    assert_eq!(e.kind(), kind, "kind for {body:?}: {e}");
    e.message().to_owned()
}

fn accepts(body: &str) {
    let errors = errors_for(body);
    assert!(
        errors.is_empty(),
        "expected {body:?} to validate, got {errors:?}"
    );
}

#[test]
fn syntax_error_reports_line_and_column() {
    let errors = ConfigDocument::parse("schema_version = 1\n[node\n")
        .expect_err("syntax error")
        .into_vec();
    assert_eq!(errors.len(), 1, "one syntax error");
    assert_eq!(errors[0].kind(), Kind::Syntax, "kind");
    assert_eq!(errors[0].path(), None, "document-level");
    assert!(
        errors[0]
            .message()
            .starts_with("invalid toml at line 2, column "),
        "message: {}",
        errors[0].message()
    );
}

#[test]
fn duplicate_keys_are_syntax_errors() {
    let errors = errors_for("[node]\nname = \"a\"\nname = \"b\"\n");
    assert_eq!(errors.len(), 1, "one error");
    assert_eq!(errors[0].kind(), Kind::Syntax, "kind");
}

#[test]
fn missing_schema_version() {
    let errors = ConfigDocument::parse("[node]\nname = \"a\"\n")
        .expect_err("missing version")
        .into_vec();
    assert_eq!(errors.len(), 1, "one error");
    assert_eq!(errors[0].kind(), Kind::MissingSchemaVersion, "kind");
    assert_eq!(errors[0].path(), Some("schema_version"), "path");
}

#[test]
fn empty_text_is_missing_schema_version() {
    let errors = ConfigDocument::parse("").expect_err("empty").into_vec();
    assert_eq!(errors[0].kind(), Kind::MissingSchemaVersion, "kind");
}

#[test]
fn unsupported_schema_version() {
    for v in ["0", "2", "-1"] {
        let errors = ConfigDocument::parse(&format!("schema_version = {v}\n"))
            .expect_err("bad version")
            .into_vec();
        assert_eq!(errors.len(), 1, "one error for {v}");
        assert_eq!(
            errors[0].kind(),
            Kind::UnsupportedSchemaVersion,
            "kind for {v}"
        );
        assert_eq!(
            errors[0].message(),
            format!("unsupported schema version {v}; this library supports 1"),
            "message"
        );
    }
}

#[test]
fn schema_version_of_wrong_type() {
    let errors = ConfigDocument::parse("schema_version = \"1\"\n")
        .expect_err("string version")
        .into_vec();
    assert_eq!(errors[0].kind(), Kind::WrongType, "kind");
    assert_eq!(errors[0].path(), Some("schema_version"), "path");
}

#[test]
fn unknown_top_level_key_and_table() {
    single("colour = \"red\"\n", "colour", Kind::UnknownKey);
    single("[extra]\nx = 1\n", "extra", Kind::UnknownKey);
}

#[test]
fn unknown_key_in_known_table() {
    let msg = single(
        "[node]\nnickname = \"x\"\n",
        "node.nickname",
        Kind::UnknownKey,
    );
    assert_eq!(msg, "unknown key", "message");
}

#[test]
fn nested_table_inside_section_is_unknown() {
    single("[node.extra]\nx = 1\n", "node.extra", Kind::UnknownKey);
}

#[test]
fn section_that_is_not_a_table() {
    let msg = single("node = 5\n", "node", Kind::WrongType);
    assert_eq!(msg, "expected a table", "message");
    single(
        "[[limits]]\nmax_body_bytes = 2048\n",
        "limits",
        Kind::WrongType,
    );
}

#[test]
fn dotted_keys_and_inline_tables_are_accepted() {
    accepts("node.name = \"dotted\"\n");
    accepts("limits = { max_body_bytes = 2048 }\n");
    let errors = errors_for("limits = { max_body_bytes = 1 }\n");
    assert_eq!(
        errors[0].kind(),
        Kind::OutOfRange,
        "inline table still validated"
    );
}

#[test]
fn wrong_types_name_expected_and_found() {
    let cases = [
        (
            "[node]\nname = 3\n",
            "node.name",
            "expected a string, found an integer",
        ),
        (
            "[federation]\negress_enabled = \"yes\"\n",
            "federation.egress_enabled",
            "expected a boolean, found a string",
        ),
        (
            "[limits]\nmax_body_bytes = 2048.0\n",
            "limits.max_body_bytes",
            "expected an integer, found a float",
        ),
        (
            "[backup]\nage_recipients = \"age1x\"\n",
            "backup.age_recipients",
            "expected a list of strings, found a string",
        ),
        (
            "[backup]\nage_recipients = [1]\n",
            "backup.age_recipients",
            "expected a list of strings, found an array containing non-string elements",
        ),
        (
            "[node]\nname = 1979-05-27\n",
            "node.name",
            "expected a string, found a datetime",
        ),
        (
            "[node.name]\nx = 1\n",
            "node.name",
            "expected a string, found a table",
        ),
        (
            "[secrets]\npod_admin_key_ref = false\n",
            "secrets.pod_admin_key_ref",
            "expected a string, found a boolean",
        ),
    ];
    for (body, path, message) in cases {
        let got = single(body, path, Kind::WrongType);
        assert_eq!(got, message, "message for {body:?}");
    }
}

#[test]
fn integer_ranges_are_inclusive() {
    accepts("[limits]\nmax_body_bytes = 1024\nmax_outstanding_challenges = 1\n");
    accepts("[limits]\nmax_body_bytes = 1048576\nmax_outstanding_challenges = 64\n");
    let msg = single(
        "[limits]\nmax_body_bytes = 1023\n",
        "limits.max_body_bytes",
        Kind::OutOfRange,
    );
    assert_eq!(msg, "must be between 1024 and 1048576", "message");
    single(
        "[limits]\nmax_body_bytes = 1048577\n",
        "limits.max_body_bytes",
        Kind::OutOfRange,
    );
    single(
        "[limits]\nmax_outstanding_challenges = 0\n",
        "limits.max_outstanding_challenges",
        Kind::OutOfRange,
    );
    single(
        "[limits]\nmax_outstanding_challenges = 65\n",
        "limits.max_outstanding_challenges",
        Kind::OutOfRange,
    );
}

#[test]
fn step_two_integer_ranges_are_inclusive() {
    accepts("[membership]\nmax_tenants = 1\ninvitation_ttl_secs = 60\n");
    accepts("[membership]\nmax_tenants = 10000\ninvitation_ttl_secs = 2592000\n");
    accepts(
        "[limits]\nmax_pod_body_bytes = 1024\nadmission_requests_per_minute = 1\nmin_pod_free_bytes = 0\n",
    );
    accepts(
        "[limits]\nmax_pod_body_bytes = 52428800\nadmission_requests_per_minute = 6000\nmin_pod_free_bytes = 9223372036854775807\n",
    );
    let cases = [
        (
            "[membership]\nmax_tenants = 0\n",
            "membership.max_tenants",
            "must be between 1 and 10000",
        ),
        (
            "[membership]\nmax_tenants = 10001\n",
            "membership.max_tenants",
            "must be between 1 and 10000",
        ),
        (
            "[membership]\ninvitation_ttl_secs = 59\n",
            "membership.invitation_ttl_secs",
            "must be between 60 and 2592000",
        ),
        (
            "[membership]\ninvitation_ttl_secs = 2592001\n",
            "membership.invitation_ttl_secs",
            "must be between 60 and 2592000",
        ),
        (
            "[limits]\nmax_pod_body_bytes = 1023\n",
            "limits.max_pod_body_bytes",
            "must be between 1024 and 52428800",
        ),
        (
            "[limits]\nmax_pod_body_bytes = 52428801\n",
            "limits.max_pod_body_bytes",
            "must be between 1024 and 52428800",
        ),
        (
            "[limits]\nadmission_requests_per_minute = 0\n",
            "limits.admission_requests_per_minute",
            "must be between 1 and 6000",
        ),
        (
            "[limits]\nadmission_requests_per_minute = 6001\n",
            "limits.admission_requests_per_minute",
            "must be between 1 and 6000",
        ),
        (
            "[limits]\nmin_pod_free_bytes = -1\n",
            "limits.min_pod_free_bytes",
            "must be between 0 and 9223372036854775807",
        ),
    ];
    for (body, path, message) in cases {
        assert_eq!(single(body, path, Kind::OutOfRange), message, "{body}");
    }
    single(
        "[membership]\ninvitations_enabled = \"yes\"\n",
        "membership.invitations_enabled",
        Kind::WrongType,
    );
}

#[test]
fn step_two_fields_default_and_read_back() {
    let defaults = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    let c = defaults.config();
    assert_eq!(c.max_tenants(), 8, "tenants");
    assert!(c.invitations_enabled(), "invitations");
    assert_eq!(c.invitation_ttl_secs(), 604_800, "ttl");
    assert_eq!(c.max_pod_body_bytes(), 16_777_216, "pod body");
    assert_eq!(c.admission_requests_per_minute(), 30, "admission rate");
    assert_eq!(c.min_pod_free_bytes(), 1_073_741_824, "free bytes");

    let doc = ConfigDocument::parse(
        "schema_version = 1
[membership]
max_tenants = 2
invitations_enabled = false
invitation_ttl_secs = 3600
[limits]
max_pod_body_bytes = 2048
admission_requests_per_minute = 5
min_pod_free_bytes = 5000000000
",
    )
    .expect("valid document");
    let c = doc.config();
    assert_eq!(c.max_tenants(), 2, "tenants");
    assert!(!c.invitations_enabled(), "invitations");
    assert_eq!(c.invitation_ttl_secs(), 3600, "ttl");
    assert_eq!(c.max_pod_body_bytes(), 2048, "pod body");
    assert_eq!(c.admission_requests_per_minute(), 5, "admission rate");
    assert_eq!(
        c.min_pod_free_bytes(),
        5_000_000_000,
        "free bytes beyond u32"
    );
}

#[test]
fn node_name_rules() {
    accepts("[node]\nname = \"Node One ✓\"\n");
    let path = "node.name";
    assert_eq!(
        single("[node]\nname = \"\"\n", path, Kind::InvalidValue),
        "must not be empty",
        "empty"
    );
    let long = "x".repeat(65);
    assert_eq!(
        single(
            &format!("[node]\nname = \"{long}\"\n"),
            path,
            Kind::InvalidValue
        ),
        "must be at most 64 characters",
        "long"
    );
    accepts(&format!("[node]\nname = \"{}\"\n", "é".repeat(64)));
    assert_eq!(
        single("[node]\nname = \"a\\tb\"\n", path, Kind::InvalidValue),
        "must not contain control characters",
        "control"
    );
}

#[test]
fn canonical_origin_accepts_empty_and_https_origins() {
    for origin in [
        "",
        "https://pod.example.org",
        "https://pod.example.org:8443",
        "https://192.0.2.1",
        "https://[2001:db8::1]",
        "https://[2001:db8::1]:8443",
        "https://localhost",
    ] {
        accepts(&format!("[node]\ncanonical_origin = \"{origin}\"\n"));
    }
}

#[test]
fn canonical_origin_rejections() {
    let path = "node.canonical_origin";
    let cases = [
        ("http://pod.example.org", "must start with \"https://\""),
        ("pod.example.org", "must start with \"https://\""),
        (
            "https://pod.example.org/",
            "must be an origin with no path, query, fragment or trailing slash",
        ),
        (
            "https://pod.example.org/app",
            "must be an origin with no path, query, fragment or trailing slash",
        ),
        (
            "https://pod.example.org?x=1",
            "must be an origin with no path, query, fragment or trailing slash",
        ),
        (
            "https://pod.example.org#top",
            "must be an origin with no path, query, fragment or trailing slash",
        ),
        (
            "https://user@pod.example.org",
            "must not contain user information",
        ),
        (
            "https://Pod.Example.org",
            "must name a valid lowercase host",
        ),
        ("https://", "must name a valid lowercase host"),
        ("https://-bad.example", "must name a valid lowercase host"),
        ("https://a..b", "must name a valid lowercase host"),
        ("https://[not-ipv6]", "must name a valid lowercase host"),
        ("https://[::1", "has an unterminated ipv6 literal"),
        ("https://[::1]x", "has text after the ipv6 literal"),
        (
            "https://pod.example.org:0",
            "must have a port between 1 and 65535",
        ),
        (
            "https://pod.example.org:65536",
            "must have a port between 1 and 65535",
        ),
        (
            "https://pod.example.org:",
            "must have a port between 1 and 65535",
        ),
        (
            "https://pod.example.org:08443",
            "must have a port between 1 and 65535",
        ),
        (
            "https://pod.example.org:443",
            "must omit the default port 443",
        ),
        (
            "https://pod example.org",
            "must not contain whitespace or control characters",
        ),
    ];
    for (origin, message) in cases {
        let got = single(
            &format!("[node]\ncanonical_origin = \"{origin}\"\n"),
            path,
            Kind::InvalidValue,
        );
        assert_eq!(got, message, "message for {origin:?}");
    }
}

#[test]
fn listen_address_must_be_loopback() {
    for addr in ["127.0.0.1:7460", "127.0.0.2:1", "[::1]:7460"] {
        accepts(&format!("[listen]\naddress = \"{addr}\"\n"));
    }
    let path = "listen.address";
    for addr in ["0.0.0.0:7460", "192.0.2.1:7460", "[::]:7460"] {
        let msg = single(
            &format!("[listen]\naddress = \"{addr}\"\n"),
            path,
            Kind::InvalidValue,
        );
        assert_eq!(msg, "must use a loopback ip address", "message for {addr}");
    }
    for addr in ["localhost:7460", "127.0.0.1", "127.0.0.1:99999", ""] {
        let msg = single(
            &format!("[listen]\naddress = \"{addr}\"\n"),
            path,
            Kind::InvalidValue,
        );
        assert!(
            msg.starts_with("must be a socket address"),
            "message for {addr:?}: {msg}"
        );
    }
}

#[test]
fn storage_dirs_must_be_absolute_normalised_paths() {
    accepts("[storage]\nstate_dir = \"/srv/s\"\nbackup_dir = \"/srv/b\"\n");
    let cases = [
        (
            "relative/dir",
            "must be an absolute path starting with \"/\"",
        ),
        ("", "must be an absolute path starting with \"/\""),
        ("/", "must not be the filesystem root"),
        ("/srv/b/", "must not end with \"/\""),
        ("/srv//b", "must not contain empty components"),
        ("/srv/./b", "must not contain \".\" or \"..\" components"),
        ("/srv/../b", "must not contain \".\" or \"..\" components"),
        ("/srv/\\u0000b", "must not contain control characters"),
    ];
    for (dir, message) in cases {
        let got = single(
            &format!("[storage]\nbackup_dir = \"{dir}\"\n"),
            "storage.backup_dir",
            Kind::InvalidValue,
        );
        assert_eq!(got, message, "message for {dir:?}");
        single(
            &format!("[storage]\nstate_dir = \"{dir}\"\n"),
            "storage.state_dir",
            Kind::InvalidValue,
        );
    }
}

#[test]
fn storage_dirs_must_differ_and_not_nest() {
    let path = "storage.backup_dir";
    let cases = [
        ("/srv/x", "/srv/x", "must differ from storage.state_dir"),
        (
            "/srv/x",
            "/srv/x/backups",
            "must not lie inside storage.state_dir",
        ),
        (
            "/srv/x/state",
            "/srv/x",
            "must not contain storage.state_dir",
        ),
    ];
    for (state, backup, message) in cases {
        let got = single(
            &format!("[storage]\nstate_dir = \"{state}\"\nbackup_dir = \"{backup}\"\n"),
            path,
            Kind::Conflict,
        );
        assert_eq!(got, message, "message for {state} / {backup}");
    }
    // A shared prefix that is not a path component is not nesting.
    accepts("[storage]\nstate_dir = \"/srv/x\"\nbackup_dir = \"/srv/xy\"\n");
}

#[test]
fn conflict_is_not_reported_when_a_dir_is_already_invalid() {
    let errors = errors_for("[storage]\nstate_dir = \"/srv/x/\"\nbackup_dir = \"/srv/x/\"\n");
    let kinds: Vec<Kind> = errors.iter().map(ValidationError::kind).collect();
    assert_eq!(
        kinds,
        [Kind::InvalidValue, Kind::InvalidValue],
        "no conflict"
    );
}

#[test]
fn age_recipients_must_be_post_quantum() {
    accepts(&format!(
        "[backup]\nage_recipients = [\"{}\", \"{}\"]\n",
        pq(0),
        pq(1)
    ));
    accepts("[backup]\nage_recipients = []\n");
    let msg = single(
        &format!(
            "[backup]\nage_recipients = [\"{}\", \"ssh-ed25519 AAAA\"]\n",
            pq(0)
        ),
        "backup.age_recipients",
        Kind::InvalidValue,
    );
    assert_eq!(
        msg, "entry 2 must be a post-quantum age recipient beginning with \"age1pq1\"",
        "message"
    );
    let msg = single(
        &format!("[backup]\nage_recipients = [\"{CLASSICAL_RECIPIENT}\"]\n"),
        "backup.age_recipients",
        Kind::InvalidValue,
    );
    assert!(
        msg.starts_with("entry 1 is a classical age recipient"),
        "{msg}"
    );
    single(
        "[backup]\nage_recipients = [\"age1\"]\n",
        "backup.age_recipients",
        Kind::InvalidValue,
    );
}

#[test]
fn secret_ref_rules_never_echo_the_value() {
    accepts("[secrets]\npod_admin_key_ref = \"keystore:pod-admin\"\n");
    let msg = single(
        "[secrets]\npod_admin_key_ref = \"has space-SECRETMARK\"\n",
        "secrets.pod_admin_key_ref",
        Kind::InvalidValue,
    );
    assert_eq!(
        msg, "must not contain whitespace or control characters",
        "message"
    );
    assert!(!msg.contains("SECRETMARK"), "value not echoed");
}

#[test]
fn every_error_is_reported_not_just_the_first() {
    let body = "\
colour = 1
[node]
name = \"\"
canonical_origin = \"http://x\"
extra = true
[listen]
address = \"0.0.0.0:1\"
[limits]
max_body_bytes = 1
max_outstanding_challenges = \"many\"
[storage]
state_dir = \"/a\"
backup_dir = \"/a\"
";
    let errors =
        ConfigDocument::parse(&format!("schema_version = 9\n{body}")).expect_err("many errors");
    let got: Vec<(Option<&str>, Kind)> = errors.iter().map(|e| (e.path(), e.kind())).collect();
    assert_eq!(
        got,
        [
            (Some("schema_version"), Kind::UnsupportedSchemaVersion),
            (Some("colour"), Kind::UnknownKey),
            (Some("node.extra"), Kind::UnknownKey),
            (Some("node.name"), Kind::InvalidValue),
            (Some("node.canonical_origin"), Kind::InvalidValue),
            (Some("listen.address"), Kind::InvalidValue),
            (Some("limits.max_body_bytes"), Kind::OutOfRange),
            (Some("limits.max_outstanding_challenges"), Kind::WrongType),
            (Some("storage.backup_dir"), Kind::Conflict),
        ],
        "all errors in report order"
    );
    assert_eq!(errors.len(), 9, "count");
    assert!(
        errors
            .to_string()
            .starts_with("invalid configuration (9 errors); schema_version: "),
        "display: {errors}"
    );
}

#[test]
fn messages_are_lowercase_without_trailing_punctuation() {
    let body = "colour = 1\n[node]\nname = \"\"\n[limits]\nmax_body_bytes = 1\n";
    for text in [
        format!("schema_version = 3\n{body}"),
        "[node\n".to_owned(),
        String::new(),
    ] {
        let errors = ConfigDocument::parse(&text).expect_err("errors");
        for e in &errors {
            let m = e.message();
            let first = m.chars().next().expect("non-empty message");
            assert!(!first.is_uppercase(), "message starts lowercase: {m}");
            assert!(!m.ends_with('.'), "no trailing full stop: {m}");
        }
    }
}

#[test]
fn errors_serialise_with_path_kind_and_message() {
    let errors =
        ConfigDocument::parse("schema_version = 1\n[node]\nname = \"\"\n").expect_err("invalid");
    let json = serde_json::to_value(&errors).expect("serialises");
    assert_eq!(
        json,
        serde_json::json!([
            {"kind": "invalid_value", "path": "node.name", "message": "must not be empty"}
        ]),
        "json shape"
    );
}

#[test]
fn typed_config_reflects_document() {
    let recipient = pq(0);
    let doc = ConfigDocument::parse(&format!(
        "schema_version = 1
[node]
name = \"alpha\"
canonical_origin = \"https://pod.example.org\"
[listen]
address = \"[::1]:9000\"
[storage]
state_dir = \"/srv/state\"
backup_dir = \"/srv/backups\"
[backup]
age_recipients = [\"{recipient}\"]
[secrets]
pod_admin_key_ref = \"keystore:pod-admin\"
[federation]
egress_enabled = true
[limits]
max_body_bytes = 4096
max_outstanding_challenges = 3
",
    ))
    .expect("valid document");
    let c = doc.config();
    assert_eq!(c.node_name(), "alpha", "name");
    assert_eq!(
        c.canonical_origin(),
        Some("https://pod.example.org"),
        "origin"
    );
    assert_eq!(
        c.listen_address(),
        "[::1]:9000".parse::<std::net::SocketAddr>().expect("addr"),
        "listen"
    );
    assert_eq!(c.state_dir(), std::path::Path::new("/srv/state"), "state");
    assert_eq!(
        c.backup_dir(),
        std::path::Path::new("/srv/backups"),
        "backup"
    );
    assert_eq!(c.age_recipients(), [recipient], "recipients");
    assert_eq!(
        c.pod_admin_key_ref()
            .map(stratum_node_config::SecretRef::as_str),
        Some("keystore:pod-admin"),
        "secret ref"
    );
    assert!(c.federation_egress_enabled(), "egress");
    assert_eq!(c.max_body_bytes(), 4096, "body");
    assert_eq!(c.max_outstanding_challenges(), 3, "challenges");
    let debug = format!("{doc:?}");
    assert!(
        !debug.contains("keystore:pod-admin"),
        "debug redacts: {debug}"
    );
    assert!(
        debug.contains("SecretRef(<redacted>)"),
        "debug marks redaction"
    );
}

/// E3a.26: the removal grace and the per-tenant quota have the stated
/// defaults, inclusive ranges and zero behaviour.
#[test]
fn step_three_a_fields_default_range_and_zero() {
    let defaults = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    let c = defaults.config();
    assert_eq!(c.removal_grace_days(), 30, "grace default");
    assert_eq!(c.removal_grace().as_secs(), 2_592_000, "30 days in seconds");
    assert_eq!(c.pod_bytes_per_tenant(), 10_737_418_240, "10 GiB default");
    assert!(!c.is_over_quota(10_737_418_240), "at the limit is not over");
    assert!(c.is_over_quota(10_737_418_241), "one byte over is over");

    accepts("[membership]\nremoval_grace_days = 0\n[limits]\npod_bytes_per_tenant = 0\n");
    accepts(
        "[membership]\nremoval_grace_days = 3650\n[limits]\npod_bytes_per_tenant = 9223372036854775807\n",
    );
    let zero = ConfigDocument::parse(
        "schema_version = 1\n[membership]\nremoval_grace_days = 0\n[limits]\npod_bytes_per_tenant = 0\n",
    )
    .expect("zeros are valid");
    let z = zero.config();
    assert_eq!(z.removal_grace_days(), 0, "zero grace allowed");
    assert!(z.removal_grace().is_zero(), "zero duration");
    assert_eq!(z.pod_bytes_per_tenant(), 0, "zero quota");
    assert!(!z.is_over_quota(u64::MAX), "zero means no limit");

    let max = ConfigDocument::parse(
        "schema_version = 1\n[membership]\nremoval_grace_days = 3650\n[limits]\npod_bytes_per_tenant = 9223372036854775807\n",
    )
    .expect("maxima are valid");
    assert_eq!(
        max.config().removal_grace().as_secs(),
        3650 * 86_400,
        "maximum grace"
    );
    assert_eq!(
        max.config().pod_bytes_per_tenant(),
        9_223_372_036_854_775_807,
        "maximum quota"
    );

    for (body, path, message) in [
        (
            "[membership]\nremoval_grace_days = -1\n",
            "membership.removal_grace_days",
            "must be between 0 and 3650",
        ),
        (
            "[membership]\nremoval_grace_days = 3651\n",
            "membership.removal_grace_days",
            "must be between 0 and 3650",
        ),
        (
            "[limits]\npod_bytes_per_tenant = -1\n",
            "limits.pod_bytes_per_tenant",
            "must be between 0 and 9223372036854775807",
        ),
    ] {
        assert_eq!(single(body, path, Kind::OutOfRange), message, "{body}");
    }
    single(
        "[limits]\npod_bytes_per_tenant = \"lots\"\n",
        "limits.pod_bytes_per_tenant",
        Kind::WrongType,
    );
}

#[test]
fn e3b_32_job_limit_ceilings_and_concurrency_have_the_contract_defaults_and_ranges() {
    let doc =
        ConfigDocument::parse(&stratum_node_config::schema().seed_text()).expect("seed validates");
    let c = doc.config();
    assert_eq!(c.max_concurrent_jobs(), 4, "runner.max_concurrent_jobs");
    assert_eq!(c.job_max_cpus(), 4, "4 CPUs");
    assert_eq!(c.job_max_memory_bytes(), 4 * 1024 * 1024 * 1024, "4 GiB");
    assert_eq!(c.job_max_pids(), 512, "512 processes");
    assert_eq!(c.job_max_tmp_bytes(), 1024 * 1024 * 1024, "1 GiB scratch");
    assert_eq!(c.job_max_timeout_secs(), 3600, "3600 s");
    let set = ConfigDocument::parse(
        "schema_version = 1\n[limits]\njob_max_cpus = 2\njob_max_timeout_secs = 240\n[runner]\nmax_concurrent_jobs = 1\n",
    )
    .expect("valid");
    assert_eq!(set.config().job_max_cpus(), 2, "set cpus");
    assert_eq!(set.config().job_max_timeout_secs(), 240, "set timeout");
    assert_eq!(set.config().max_concurrent_jobs(), 1, "set concurrency");
    for (text, path) in [
        ("[limits]\njob_max_cpus = 0\n", "limits.job_max_cpus"),
        ("[limits]\njob_max_cpus = 65\n", "limits.job_max_cpus"),
        (
            "[limits]\njob_max_timeout_secs = 239\n",
            "limits.job_max_timeout_secs",
        ),
        (
            "[limits]\njob_max_timeout_secs = 86400\n",
            "limits.job_max_timeout_secs",
        ),
        (
            "[limits]\njob_max_memory_bytes = 1048575\n",
            "limits.job_max_memory_bytes",
        ),
        ("[limits]\njob_max_pids = 0\n", "limits.job_max_pids"),
        (
            "[limits]\njob_max_tmp_bytes = -1\n",
            "limits.job_max_tmp_bytes",
        ),
        (
            "[runner]\nmax_concurrent_jobs = 0\n",
            "runner.max_concurrent_jobs",
        ),
        (
            "[runner]\nmax_concurrent_jobs = \"four\"\n",
            "runner.max_concurrent_jobs",
        ),
        ("[runner]\nmax_containers = 4\n", "runner.max_containers"),
    ] {
        let errors = errors_for(text);
        assert!(
            errors.iter().any(|e| e.path() == Some(path)),
            "{text}: {errors:?}"
        );
    }
}

#[test]
fn e3b_32_max_pod_body_bytes_stays_capped_at_50_mib() {
    accepts("[limits]\nmax_pod_body_bytes = 52428800\n");
    let errors = errors_for("[limits]\nmax_pod_body_bytes = 52428801\n");
    assert_eq!(errors.len(), 1, "above 50 MiB refused: {errors:?}");
    assert_eq!(errors[0].kind(), Kind::OutOfRange, "out of range");
}

#[test]
fn e3b_32_workspace_bytes_per_tenant_has_the_contract_default_floor_and_ceiling() {
    const FLOOR: i64 = 67_108_864;
    const CEILING: i64 = 1_099_511_627_776;
    let field = stratum_node_config::schema()
        .fields()
        .find(|f| f.path() == "limits.workspace_bytes_per_tenant")
        .expect("the field is in the schema");
    assert_eq!(
        field.apply_class(),
        stratum_node_config::ApplyClass::Live,
        "applies live"
    );
    assert!(
        matches!(
            field.value_type(),
            stratum_node_config::ValueType::Integer {
                min: FLOOR,
                max: CEILING
            }
        ),
        "an integer from 64 MiB to 1 TiB: {:?}",
        field.value_type()
    );

    // The default: 10 GiB, in the seed and in a document that leaves it out.
    let seed =
        ConfigDocument::parse(&stratum_node_config::schema().seed_text()).expect("seed validates");
    assert_eq!(
        seed.config().workspace_bytes_per_tenant(),
        10 * 1024 * 1024 * 1024,
        "the seed's default is 10 GiB"
    );
    let minimal = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    assert_eq!(
        minimal.config().workspace_bytes_per_tenant(),
        10_737_418_240,
        "the default without the key"
    );

    // The floor and the ceiling are inclusive, and read back exactly.
    for (value, what) in [
        (FLOOR, "the floor, 64 MiB"),
        (1_073_741_824, "1 GiB, the trial's size"),
        (CEILING, "the ceiling, 1 TiB"),
    ] {
        let doc = ConfigDocument::parse(&format!(
            "schema_version = 1\n[limits]\nworkspace_bytes_per_tenant = {value}\n"
        ))
        .unwrap_or_else(|err| panic!("{what} is accepted: {err:?}"));
        assert_eq!(
            i64::try_from(doc.config().workspace_bytes_per_tenant()).expect("fits"),
            value,
            "{what} reads back"
        );
    }

    // One below the floor, zero, a negative size and one above the ceiling.
    for value in [FLOOR - 1, 0, -1, CEILING + 1, i64::MAX] {
        let message = single(
            &format!("[limits]\nworkspace_bytes_per_tenant = {value}\n"),
            "limits.workspace_bytes_per_tenant",
            Kind::OutOfRange,
        );
        assert_eq!(
            message, "must be between 67108864 and 1099511627776",
            "{value}: the message names both bounds"
        );
    }
    single(
        "[limits]\nworkspace_bytes_per_tenant = \"10GiB\"\n",
        "limits.workspace_bytes_per_tenant",
        Kind::WrongType,
    );
    single(
        "[limits]\nworkspace_bytes_per_tenant = 1.5e9\n",
        "limits.workspace_bytes_per_tenant",
        Kind::WrongType,
    );
}

#[test]
fn e3b_32_workspace_bytes_per_tenant_changes_the_public_hash() {
    let default = ConfigDocument::parse("schema_version = 1\n").expect("minimal");
    let explicit_default = ConfigDocument::parse(
        "schema_version = 1\n[limits]\nworkspace_bytes_per_tenant = 10737418240\n",
    )
    .expect("the default, written out");
    let one_gib = ConfigDocument::parse(
        "schema_version = 1\n[limits]\nworkspace_bytes_per_tenant = 1073741824\n",
    )
    .expect("1 GiB");
    let two_gib = ConfigDocument::parse(
        "schema_version = 1\n[limits]\nworkspace_bytes_per_tenant = 2147483648\n",
    )
    .expect("2 GiB");

    assert_eq!(
        default.public_hash(),
        explicit_default.public_hash(),
        "writing the default out does not change the hash"
    );
    assert_ne!(
        default.public_hash(),
        one_gib.public_hash(),
        "another value changes the hash"
    );
    assert_ne!(
        one_gib.public_hash(),
        two_gib.public_hash(),
        "each value has its own hash"
    );

    // The field is public: it is in the view and in the canonical text the
    // hash is taken over, in path order after the pod limit.
    assert_eq!(
        one_gib
            .public_config()
            .get("limits.workspace_bytes_per_tenant"),
        Some(&stratum_node_config::Value::Integer(1_073_741_824)),
        "in the public view"
    );
    let text = default.public_config().canonical_text();
    assert!(
        text.contains(
            "limits.pod_bytes_per_tenant = 10737418240\nlimits.workspace_bytes_per_tenant = 10737418240\nlisten.address"
        ),
        "in the canonical text, in path order: {text}"
    );
}

/// SJ28 (configuration half): the three Step 4f limits have schema
/// entries, the contract's defaults (16, 300, 2), ranges and the `live`
/// apply class, and appear in the serialised schema `stratum config
/// schema` prints.
#[test]
fn sj28_the_fair_limits_have_schema_entries_defaults_ranges_and_a_live_class() {
    let schema = stratum_node_config::schema();
    let json = serde_json::to_value(schema).expect("schema serialises");
    let fields = json["fields"].as_array().expect("fields");
    for (path, default, min, max) in [
        ("limits.installations_per_tenant", 16, 1, 1024),
        ("limits.job_min_interval_secs", 300, 300, 31_536_000),
        ("runner.max_concurrent_jobs_per_tenant", 2, 1, 256),
    ] {
        let field = schema
            .fields()
            .find(|f| f.path() == path)
            .unwrap_or_else(|| panic!("{path} is in the schema"));
        assert_eq!(
            field.apply_class(),
            stratum_node_config::ApplyClass::Live,
            "{path} takes effect without a restart"
        );
        assert!(!field.description().is_empty(), "{path} is described");
        let shown = fields
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("{path} is in the serialised schema"));
        assert_eq!(
            shown["type"],
            serde_json::json!({"kind": "integer", "min": min, "max": max}),
            "{path} range"
        );
        assert_eq!(shown["default"], default, "{path} default");
        assert_eq!(shown["apply_class"], "live", "{path} class");
    }

    let seed = ConfigDocument::parse(&schema.seed_text()).expect("seed validates");
    let c = seed.config();
    assert_eq!(c.installations_per_tenant(), 16, "default installations");
    assert_eq!(c.job_min_interval_secs(), 300, "default floor");
    assert_eq!(c.max_concurrent_jobs_per_tenant(), 2, "default concurrency");

    let set = ConfigDocument::parse(
        "schema_version = 1\n[limits]\ninstallations_per_tenant = 3\njob_min_interval_secs = 3600\n[runner]\nmax_concurrent_jobs_per_tenant = 1\n",
    )
    .expect("valid");
    assert_eq!(
        set.config().installations_per_tenant(),
        3,
        "set installations"
    );
    assert_eq!(set.config().job_min_interval_secs(), 3600, "set floor");
    assert_eq!(
        set.config().max_concurrent_jobs_per_tenant(),
        1,
        "set concurrency"
    );
    assert_ne!(
        set.public_hash(),
        seed.public_hash(),
        "the limits are public: they change the public hash"
    );

    for (text, path) in [
        (
            "[limits]\ninstallations_per_tenant = 0\n",
            "limits.installations_per_tenant",
        ),
        (
            "[limits]\ninstallations_per_tenant = 1025\n",
            "limits.installations_per_tenant",
        ),
        (
            "[limits]\njob_min_interval_secs = 299\n",
            "limits.job_min_interval_secs",
        ),
        (
            "[limits]\njob_min_interval_secs = 31536001\n",
            "limits.job_min_interval_secs",
        ),
        (
            "[runner]\nmax_concurrent_jobs_per_tenant = 0\n",
            "runner.max_concurrent_jobs_per_tenant",
        ),
        (
            "[runner]\nmax_concurrent_jobs_per_tenant = 257\n",
            "runner.max_concurrent_jobs_per_tenant",
        ),
        (
            "[runner]\nmax_concurrent_jobs_per_tenant = \"two\"\n",
            "runner.max_concurrent_jobs_per_tenant",
        ),
    ] {
        let errors = errors_for(text);
        assert!(
            errors.iter().any(|e| e.path() == Some(path)),
            "{text}: {errors:?}"
        );
    }
}

// ------------------------------------------------- forum tier, slice S1

/// FT1 (configuration half): `node.browser_origins` defaults to an empty
/// list, takes effect live, and reads back through the typed view.
#[test]
fn ft1_browser_origins_default_to_empty_and_apply_live() {
    let schema = stratum_node_config::schema();
    let field = schema
        .field("node.browser_origins")
        .expect("node.browser_origins is in the schema");
    assert_eq!(
        field.apply_class(),
        stratum_node_config::ApplyClass::Live,
        "live"
    );
    assert_eq!(
        field.value_type(),
        stratum_node_config::ValueType::StringList,
        "a list of strings"
    );
    let seed = ConfigDocument::parse(&schema.seed_text()).expect("seed validates");
    assert!(seed.config().browser_origins().is_empty(), "off by default");
    let set = ConfigDocument::parse(
        "schema_version = 1\n[node]\ncanonical_origin = \"https://stratum.example\"\nbrowser_origins = [\"https://forum.example\", \"https://forum.example:8443\"]\n",
    )
    .expect("valid");
    assert_eq!(
        set.config().browser_origins(),
        ["https://forum.example", "https://forum.example:8443"],
        "read back in order"
    );
}

/// FT2: an entry must pass the `node.canonical_origin` rule. Plain http,
/// an uppercase host, a trailing slash, a path, `null`, `*`, a wildcard
/// host and the empty string are each refused, naming the field.
#[test]
fn ft2_each_browser_origin_must_pass_the_canonical_origin_rule() {
    for bad in [
        "http://forum.example",
        "https://Forum.example",
        "https://forum.example/",
        "https://forum.example/x",
        "null",
        "*",
        "https://*.forum.example",
        "",
        "https://forum.example:443",
        "https://user@forum.example",
        "https://forum.example?x",
    ] {
        let body = format!("[node]\nbrowser_origins = [{}]\n", toml_string(bad));
        let message = single(&body, "node.browser_origins", Kind::InvalidValue);
        assert!(message.starts_with("entry 1 "), "{bad:?}: {message}");
    }
    // The position is named for a later entry.
    let message = single(
        "[node]\nbrowser_origins = [\"https://forum.example\", \"http://forum.example\"]\n",
        "node.browser_origins",
        Kind::InvalidValue,
    );
    assert_eq!(message, "entry 2 must start with \"https://\"");
    accepts("[node]\nbrowser_origins = [\"https://forum.example\", \"https://[2001:db8::1]:8443\", \"https://192.0.2.7\"]\n");
}

fn toml_string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// FT3: more than eight entries, an entry listed twice, or an entry equal
/// to `node.canonical_origin` is refused, naming the field.
#[test]
fn ft3_count_duplicates_and_the_canonical_origin_are_refused() {
    let nine: Vec<String> = (0..9)
        .map(|i| toml_string(&format!("https://forum{i}.example")))
        .collect();
    let message = single(
        &format!("[node]\nbrowser_origins = [{}]\n", nine.join(", ")),
        "node.browser_origins",
        Kind::InvalidValue,
    );
    assert_eq!(message, "must hold at most 8 origins, found 9");
    let eight = &nine[..8];
    accepts(&format!(
        "[node]\nbrowser_origins = [{}]\n",
        eight.join(", ")
    ));

    let message = single(
        "[node]\nbrowser_origins = [\"https://forum.example\", \"https://forum.example\"]\n",
        "node.browser_origins",
        Kind::InvalidValue,
    );
    assert_eq!(message, "entry 2 repeats an earlier entry");

    let message = single(
        "[node]\ncanonical_origin = \"https://stratum.example\"\nbrowser_origins = [\"https://forum.example\", \"https://stratum.example\"]\n",
        "node.browser_origins",
        Kind::Conflict,
    );
    assert_eq!(message, "entry 2 must differ from node.canonical_origin");

    // Each cross-field rule is judged on its own: the storage conflict
    // does not hide the origin conflict.
    let errors = errors_for(
        "[node]\ncanonical_origin = \"https://stratum.example\"\nbrowser_origins = [\"https://stratum.example\"]\n[storage]\nstate_dir = \"/srv/s\"\nbackup_dir = \"/srv/s\"\n",
    );
    let paths: Vec<Option<&str>> = errors.iter().map(ValidationError::path).collect();
    assert_eq!(
        paths,
        [Some("storage.backup_dir"), Some("node.browser_origins")],
        "both conflicts reported: {errors:?}"
    );
}

/// FT8 (S1 half): `node.browser_origins` is public. It is in the public
/// configuration, and changing it changes the public hash.
#[test]
fn ft8_browser_origins_are_in_the_public_configuration_and_its_hash() {
    let seed = ConfigDocument::parse(&stratum_node_config::schema().seed_text()).expect("seed");
    let set = ConfigDocument::parse(
        "schema_version = 1\n[node]\nbrowser_origins = [\"https://forum.example\"]\n",
    )
    .expect("valid");
    assert!(
        set.public_config()
            .canonical_text()
            .contains("node.browser_origins = [\"https://forum.example\"]\n"),
        "in the canonical text"
    );
    let json = serde_json::to_value(set.public_config()).expect("serialises");
    assert_eq!(
        json["node.browser_origins"],
        serde_json::json!(["https://forum.example"]),
        "in the public view: {json}"
    );
    assert_ne!(set.public_hash(), seed.public_hash(), "changes the hash");
}

// ------------------------------------------------- forum tier, slice S2

/// The x-coordinate of secp256k1's generator: a valid x-only key.
const STEWARD_G: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

/// A second valid key (BIP-340 test vector 1's public key).
const STEWARD_2: &str = "dff1d77f2a671c5f36183726db2341be58feae1da2deced843240f7b502ba659";

/// Not the x-coordinate of any point (BIP-340 test vector 5).
const OFF_CURVE: &str = "eefdea4cdb677750a420fee807eacf21eb9898ae79b9768766e4faa04a2d4a34";

/// FT4: `membership.stewards` defaults to empty and applies live; each
/// entry is 64 lower-case hex digits naming a valid x-only key. Uppercase,
/// `npub`, a `did:nostr:` prefix, a wrong length, an invalid key, a
/// duplicate and a fifth entry are refused, naming the field.
#[test]
fn ft4_stewards_are_valid_x_only_keys_at_most_four() {
    let schema = stratum_node_config::schema();
    let field = schema.field("membership.stewards").expect("in the schema");
    assert_eq!(
        field.apply_class(),
        stratum_node_config::ApplyClass::Live,
        "live"
    );
    let seed = ConfigDocument::parse(&schema.seed_text()).expect("seed");
    assert!(seed.config().stewards().is_empty(), "off by default");
    let set = ConfigDocument::parse(&format!(
        "schema_version = 1\n[membership]\nstewards = [\"{STEWARD_G}\", \"{STEWARD_2}\"]\n"
    ))
    .expect("valid");
    assert_eq!(set.config().stewards(), [STEWARD_G, STEWARD_2], "read back");
    assert!(set.config().is_steward(STEWARD_2), "listed");
    assert!(!set.config().is_steward(OFF_CURVE), "not listed");

    let shape = "entry 1 must be an x-only public key in 64 lower-case hexadecimal digits, with no npub or did:nostr: prefix";
    for (bad, want) in [
        (STEWARD_G.to_ascii_uppercase(), shape.to_owned()),
        (
            "npub10elfcs4fr0l0r8af98jlmgdh9c8tcxjvz9qkw038js35mp4dma8qzvjptg".to_owned(),
            shape.to_owned(),
        ),
        (format!("did:nostr:{STEWARD_G}"), shape.to_owned()),
        (STEWARD_G[..63].to_owned(), shape.to_owned()),
        (format!("{STEWARD_G}0"), shape.to_owned()),
        (String::new(), shape.to_owned()),
        (
            OFF_CURVE.to_owned(),
            "entry 1 is not a valid x-only public key".to_owned(),
        ),
    ] {
        let message = single(
            &format!("[membership]\nstewards = [{}]\n", toml_string(&bad)),
            "membership.stewards",
            Kind::InvalidValue,
        );
        assert_eq!(message, want, "{bad:?}");
    }
    let message = single(
        &format!("[membership]\nstewards = [\"{STEWARD_G}\", \"{STEWARD_G}\"]\n"),
        "membership.stewards",
        Kind::InvalidValue,
    );
    assert_eq!(message, "entry 2 repeats an earlier entry");
    // Five keys: the first four valid keys of BIP-340's vectors and G.
    let five = [
        STEWARD_G,
        STEWARD_2,
        "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9",
        "25d1dff95105f5253c4022f628a996ad3a0d95fbf21d468a1b33f8c160d8f517",
        "d69c3509bb99e412e68b0fe8544e72837dfa30746d8be2aa65975f29d22dc7b9",
    ];
    let list: Vec<String> = five.iter().map(|k| toml_string(k)).collect();
    let message = single(
        &format!("[membership]\nstewards = [{}]\n", list.join(", ")),
        "membership.stewards",
        Kind::InvalidValue,
    );
    assert_eq!(message, "must hold at most 4 keys, found 5");
    accepts(&format!(
        "[membership]\nstewards = [{}]\n",
        list[..4].join(", ")
    ));
}

/// FT5: `membership.steward_invitation_ttl_secs` defaults to 86400 and
/// takes 60 to 604800, refusing values outside.
#[test]
fn ft5_the_steward_ttl_defaults_to_a_day_within_a_minute_and_a_week() {
    let seed = ConfigDocument::parse(&stratum_node_config::schema().seed_text()).expect("seed");
    assert_eq!(seed.config().steward_invitation_ttl_secs(), 86_400, "a day");
    for ok in [60, 604_800] {
        accepts(&format!(
            "[membership]\nsteward_invitation_ttl_secs = {ok}\n"
        ));
    }
    for bad in [59, 604_801, 0, -1] {
        let message = single(
            &format!("[membership]\nsteward_invitation_ttl_secs = {bad}\n"),
            "membership.steward_invitation_ttl_secs",
            Kind::OutOfRange,
        );
        assert_eq!(message, "must be between 60 and 604800", "{bad}");
    }
}

/// FT8 (S2 half): `membership.stewards` is public: in the public view and
/// the hash (no key there is a secret).
#[test]
fn ft8_stewards_are_in_the_public_configuration_and_its_hash() {
    let seed = ConfigDocument::parse(&stratum_node_config::schema().seed_text()).expect("seed");
    let set = ConfigDocument::parse(&format!(
        "schema_version = 1\n[membership]\nstewards = [\"{STEWARD_G}\"]\n"
    ))
    .expect("valid");
    let json = serde_json::to_value(set.public_config()).expect("serialises");
    assert_eq!(
        json["membership.stewards"],
        serde_json::json!([STEWARD_G]),
        "in the public view"
    );
    assert_ne!(set.public_hash(), seed.public_hash(), "changes the hash");
}

/// SJ83: the egress switch and the two byte limits have schema entries,
/// defaults (off, 256 MiB, 1 GiB), ranges and the `live` apply class, and
/// appear in the serialised schema; the switch is public, so it changes the
/// public hash.
#[test]
fn sj83_the_egress_fields_have_schema_entries_defaults_ranges_and_a_live_class() {
    let schema = stratum_node_config::schema();
    let json = serde_json::to_value(schema).expect("schema serialises");
    let fields = json["fields"].as_array().expect("fields");
    let shown = |path: &str| {
        fields
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("{path} is in the serialised schema"))
            .clone()
    };
    for (path, default, min, max) in [
        (
            "limits.egress_bytes_per_lease",
            268_435_456_u64,
            1_u64,
            1_099_511_627_776_u64,
        ),
        (
            "limits.egress_bytes_per_tenant_day",
            1_073_741_824,
            1,
            1_099_511_627_776,
        ),
    ] {
        let field = schema.fields().find(|f| f.path() == path).expect(path);
        assert_eq!(field.apply_class(), stratum_node_config::ApplyClass::Live);
        let entry = shown(path);
        assert_eq!(
            entry["type"],
            serde_json::json!({"kind": "integer", "min": min, "max": max}),
            "{path} range"
        );
        assert_eq!(entry["default"], default, "{path} default");
        assert_eq!(entry["apply_class"], "live");
    }
    let switch = shown("egress.external_enabled");
    assert_eq!(switch["default"], false, "off by default");
    assert_eq!(switch["apply_class"], "live");

    let seed = ConfigDocument::parse(&schema.seed_text()).expect("seed validates");
    assert!(!seed.config().egress_external_enabled());
    let on = ConfigDocument::parse(
        "schema_version = 1\n[egress]\nexternal_enabled = true\n[limits]\negress_bytes_per_lease = 1000\negress_bytes_per_tenant_day = 5000\n",
    )
    .expect("valid");
    assert!(on.config().egress_external_enabled());
    assert_eq!(on.config().egress_bytes_per_lease(), 1000);
    assert_eq!(on.config().egress_bytes_per_tenant_day(), 5000);
    assert_ne!(on.public_hash(), seed.public_hash());
    for text in [
        "schema_version = 1\n[limits]\negress_bytes_per_lease = 0\n",
        "schema_version = 1\n[limits]\negress_bytes_per_tenant_day = 1099511627777\n",
        "schema_version = 1\n[egress]\nexternal_enabled = \"yes\"\n",
    ] {
        assert!(ConfigDocument::parse(text).is_err(), "{text}");
    }
}

/// SJ134: the LAN class's switches. `egress.lan_enabled` and
/// `egress.actuation_enabled` are off by default, `egress.lan_cidrs` is
/// empty; a range is accepted only if it is canonical, inside private space
/// and clear of everything no class may reach; every one applies live.
#[test]
fn sj134_the_lan_switches_default_off_and_the_ranges_are_checked() {
    let schema = stratum_node_config::schema();
    let json = serde_json::to_value(schema).expect("schema serialises");
    let fields = json["fields"].as_array().expect("fields");
    let shown = |path: &str| {
        fields
            .iter()
            .find(|f| f["path"] == path)
            .cloned()
            .expect(path)
    };
    for path in ["egress.lan_enabled", "egress.actuation_enabled"] {
        assert_eq!(shown(path)["default"], false, "{path} is off by default");
        assert_eq!(shown(path)["apply_class"], "live", "{path}");
    }
    assert_eq!(shown("egress.lan_cidrs")["default"], serde_json::json!([]));
    assert_eq!(shown("egress.lan_cidrs")["apply_class"], "live");

    let seed = ConfigDocument::parse(&schema.seed_text()).expect("seed validates");
    assert!(!seed.config().egress_lan_enabled());
    assert!(!seed.config().egress_actuation_enabled());
    assert_eq!(seed.config().egress_lan_cidrs().len(), 0);

    let on = ConfigDocument::parse(
        "schema_version = 1\n[egress]\nlan_enabled = true\nactuation_enabled = true\nlan_cidrs = [\"192.168.10.0/24\", \"fd12:3456::/48\"]\n",
    )
    .expect("valid");
    assert!(on.config().egress_lan_enabled());
    assert!(on.config().egress_actuation_enabled());
    assert_eq!(
        on.config()
            .egress_lan_cidrs()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["192.168.10.0/24", "fd12:3456::/48"]
    );
    assert_ne!(on.public_hash(), seed.public_hash());

    let many: Vec<String> = (0..17).map(|n| format!("\"10.{n}.0.0/16\"")).collect();
    for (what, list) in [
        ("everything", "\"0.0.0.0/0\"".to_owned()),
        ("loopback", "\"127.0.0.0/8\"".to_owned()),
        ("the metadata range", "\"169.254.0.0/16\"".to_owned()),
        ("the metadata address", "\"169.254.169.254/32\"".to_owned()),
        ("multicast", "\"224.0.0.0/4\"".to_owned()),
        ("a public range", "\"8.8.8.0/24\"".to_owned()),
        (
            "a range that holds a denied one",
            "\"128.0.0.0/1\"".to_owned(),
        ),
        ("host bits", "\"192.168.10.5/24\"".to_owned()),
        ("no prefix", "\"192.168.10.0\"".to_owned()),
        ("a leading zero", "\"192.168.010.0/24\"".to_owned()),
        ("a mapped form", "\"::ffff:192.168.10.0/120\"".to_owned()),
        (
            "AWS's IPv6 metadata network",
            "\"fd00:ec2::/32\"".to_owned(),
        ),
        ("all of fc00::/7", "\"fc00::/7\"".to_owned()),
        ("a repeat", "\"10.0.0.0/8\", \"10.0.0.0/8\"".to_owned()),
        ("seventeen", many.join(", ")),
    ] {
        let text = format!("schema_version = 1\n[egress]\nlan_cidrs = [{list}]\n");
        let errors = ConfigDocument::parse(&text).expect_err(what);
        let said = errors.to_string();
        // The rule of the field names the entry (or the bound); the second
        // check, when the configuration is read, would not.
        assert!(
            said.contains("egress.lan_cidrs")
                && (said.contains("entry ") || said.contains("at most 16 ranges")),
            "{what}: {said}"
        );
    }
    assert!(ConfigDocument::parse(
        "schema_version = 1\n[egress]\nlan_cidrs = \"192.168.10.0/24\"\n"
    )
    .is_err());
    assert!(
        ConfigDocument::parse("schema_version = 1\n[egress]\nlan_enabled = \"yes\"\n").is_err()
    );
}
