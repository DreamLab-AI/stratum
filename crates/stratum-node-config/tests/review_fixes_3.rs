//! Regression tests for the round-3 cross-vendor review of this crate:
//! C-B1 (the recipient count the node can honour) and C-C1 (line endings
//! of edited documents). The evidence report says which failed before
//! their fix.

mod common;

use common::pq;
use stratum_node_config::{
    preview, schema, Change, ConfigDocument, ValidationErrorKind, Value, MAX_BACKUP_RECIPIENTS,
};

const RECIPIENTS: &str = "backup.age_recipients";

// ---- C-B1: at most MAX_BACKUP_RECIPIENTS recipients ------------------------

/// The node's signer refuses more than 32 recipients
/// (`stratum-signer/src/backup.rs`, `MAX_BACKUP_RECIPIENTS`); the published
/// constant must say the same.
#[test]
fn c_b1_limit_is_thirty_two() {
    assert_eq!(MAX_BACKUP_RECIPIENTS, 32);
}

/// A document whose recipient list repeats one valid recipient `n` times.
fn document_with(n: usize) -> String {
    let entries: Vec<String> = (0..n).map(|_| format!("  {:?},\n", pq(0))).collect();
    format!(
        "schema_version = 1\n\n[backup]\nage_recipients = [\n{}]\n",
        entries.concat()
    )
}

#[test]
fn c_b1_exactly_the_limit_is_accepted() {
    let text = document_with(MAX_BACKUP_RECIPIENTS);
    let doc = ConfigDocument::parse(&text).expect("32 recipients are valid");
    assert_eq!(doc.config().age_recipients().len(), MAX_BACKUP_RECIPIENTS);
}

#[test]
fn c_b1_one_over_the_limit_is_refused_naming_the_limit() {
    let text = document_with(MAX_BACKUP_RECIPIENTS + 1);
    let errors = ConfigDocument::parse(&text)
        .expect_err("33 recipients must be refused")
        .into_vec();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].path(), Some(RECIPIENTS));
    assert_eq!(errors[0].kind(), ValidationErrorKind::InvalidValue);
    assert_eq!(
        errors[0].message(),
        "must hold at most 32 recipients, found 33"
    );
}

#[test]
fn c_b1_the_count_is_checked_before_the_entries() {
    // 33 entries of which the last is malformed: the count is reported, so
    // an administrator learns of the limit before fixing entries one by one.
    let mut list: Vec<&str> = vec![pq(1); MAX_BACKUP_RECIPIENTS];
    list.push("not-a-recipient");
    let field = schema().field(RECIPIENTS).expect("field exists");
    let err = field
        .validate(&Value::from(list.as_slice()))
        .expect_err("refused");
    assert!(err.message().starts_with("must hold at most 32"), "{err}");
}

#[test]
fn c_b1_preview_reports_the_limit() {
    let base = "schema_version = 1\n";
    let list: Vec<&str> = vec![pq(2); MAX_BACKUP_RECIPIENTS + 1];
    let p = preview(base, &[Change::new(RECIPIENTS, list.as_slice())]).expect("preview runs");
    assert!(!p.is_valid());
    assert_eq!(p.errors().len(), 1, "{:?}", p.errors());
    assert!(p.errors()[0].message().contains("at most 32"));

    let ok: Vec<&str> = vec![pq(2); MAX_BACKUP_RECIPIENTS];
    let p = preview(base, &[Change::new(RECIPIENTS, ok.as_slice())]).expect("preview runs");
    assert!(p.is_valid(), "{:?}", p.errors());
}

#[test]
fn c_b1_schema_description_states_the_limit() {
    let field = schema().field(RECIPIENTS).expect("field exists");
    let want = format!("at most {MAX_BACKUP_RECIPIENTS} entries");
    assert!(
        field.description().contains(&want),
        "{:?}",
        field.description()
    );
    // The serialised schema (the HTTP schema route, the setup page and
    // `stratum config schema`) carries the same description.
    let json = serde_json::to_string(schema()).expect("schema serialises");
    assert!(json.contains(&want));
}

// ---- C-C1: an edited CRLF document stays CRLF ------------------------------

fn crlf(s: &str) -> String {
    assert!(!s.contains('\r'), "test input is written with LF");
    s.replace('\n', "\r\n")
}

/// Previews `changes` on `lf_base` and on its CRLF form, and checks the
/// results are `lf_expected` and its CRLF form exactly.
fn check_both_endings(lf_base: &str, changes: &[Change], lf_expected: &str) {
    let lf = preview(lf_base, changes).expect("preview runs");
    assert_eq!(lf.text(), lf_expected, "LF document");

    let crlf_base = crlf(lf_base);
    let p = preview(&crlf_base, changes).expect("preview runs");
    assert_eq!(p.text(), crlf(lf_expected), "CRLF document");
}

const LIST_BASE: &str = "# Stratum node\n\
schema_version = 1\n\
\n\
[node]\n\
name = \"a\" # label\n\
\n\
[backup]\n\
# keys\n\
age_recipients = [\n  \"x\", # first\n  \"y\",\n] # outer\n";

fn list(values: &[&str]) -> Change {
    Change::new(RECIPIENTS, values)
}

#[test]
fn c_c1_insert_keeps_crlf() {
    check_both_endings(
        LIST_BASE,
        &[list(&["x", "z", "y"])],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"a\" # label\n\n[backup]\n# keys\n\
         age_recipients = [\n  \"x\", # first\n  \"z\",\n  \"y\",\n] # outer\n",
    );
}

#[test]
fn c_c1_append_keeps_crlf() {
    check_both_endings(
        LIST_BASE,
        &[list(&["x", "y", "z"])],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"a\" # label\n\n[backup]\n# keys\n\
         age_recipients = [\n  \"x\", # first\n  \"y\",\n  \"z\",\n] # outer\n",
    );
}

#[test]
fn c_c1_delete_keeps_crlf() {
    check_both_endings(
        LIST_BASE,
        &[list(&["y"])],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"a\" # label\n\n[backup]\n# keys\n\
         age_recipients = [\n  \"y\",\n] # outer\n",
    );
}

#[test]
fn c_c1_reorder_keeps_crlf() {
    check_both_endings(
        LIST_BASE,
        &[list(&["y", "x"])],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"a\" # label\n\n[backup]\n# keys\n\
         age_recipients = [\n  \"y\",\n  \"x\", # first\n] # outer\n",
    );
}

#[test]
fn c_c1_clear_keeps_crlf() {
    check_both_endings(
        LIST_BASE,
        &[list(&[])],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"a\" # label\n\n[backup]\n# keys\n\
         age_recipients = [] # outer\n",
    );
}

#[test]
fn c_c1_fill_from_empty_multiline_keeps_crlf() {
    check_both_endings(
        "schema_version = 1\n[backup]\nage_recipients = [\n]\n",
        &[list(&["x", "y"])],
        "schema_version = 1\n[backup]\nage_recipients = [\n    \"x\",\n    \"y\",\n]\n",
    );
}

#[test]
fn c_c1_fill_from_empty_single_line_keeps_crlf() {
    check_both_endings(
        "schema_version = 1\n[backup]\nage_recipients = []\n",
        &[list(&["x"])],
        "schema_version = 1\n[backup]\nage_recipients = [\"x\"]\n",
    );
}

#[test]
fn c_c1_fill_an_absent_list_keeps_crlf() {
    check_both_endings(
        "schema_version = 1\n[node]\nname = \"a\"\n",
        &[list(&["x"])],
        "schema_version = 1\n[node]\nname = \"a\"\n\n[backup]\nage_recipients = [\"x\"]\n",
    );
}

#[test]
fn c_c1_scalar_edit_and_appended_table_keep_crlf() {
    check_both_endings(
        LIST_BASE,
        &[
            Change::new("node.name", "b"),
            Change::new("limits.max_body_bytes", 2048),
        ],
        "# Stratum node\nschema_version = 1\n\n[node]\nname = \"b\" # label\n\n[backup]\n# keys\n\
         age_recipients = [\n  \"x\", # first\n  \"y\",\n] # outer\n\n[limits]\nmax_body_bytes = 2048\n",
    );
}

#[test]
fn c_c1_crlf_diff_shows_only_the_edited_line() {
    let base = crlf(LIST_BASE);
    let p = preview(&base, &[Change::new("node.name", "b")]).expect("preview runs");
    // Split on LF only, so each diff line keeps the CR the document carries.
    let removed: Vec<&str> = p
        .diff()
        .split('\n')
        .filter(|l| l.starts_with('-') && !l.starts_with("---"))
        .collect();
    let added: Vec<&str> = p
        .diff()
        .split('\n')
        .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
        .collect();
    assert_eq!(removed, ["-name = \"a\" # label\r"], "{}", p.diff());
    assert_eq!(added, ["+name = \"b\" # label\r"], "{}", p.diff());
}

#[test]
fn c_c1_crlf_document_stays_valid_and_parses_back() {
    let base = crlf("schema_version = 1\n[backup]\nage_recipients = []\n");
    let p = preview(&base, &[list(&[pq(0), pq(1)])]).expect("preview runs");
    assert!(p.is_valid(), "{:?}", p.errors());
    assert!(!p.text().replace("\r\n", "").contains('\n'));
    let doc = ConfigDocument::parse(p.text()).expect("parses");
    assert_eq!(doc.config().age_recipients(), [pq(0), pq(1)]);
}

/// Mixed endings: the first line break of the base decides, and the whole
/// edited document is written with it.
#[test]
fn c_c1_mixed_document_takes_the_first_line_break() {
    let crlf_first = "schema_version = 1\r\n[node]\nname = \"a\"\n";
    let p = preview(crlf_first, &[Change::new("node.name", "b")]).expect("preview runs");
    assert_eq!(p.text(), "schema_version = 1\r\n[node]\r\nname = \"b\"\r\n");

    let lf_first = "schema_version = 1\n[node]\r\nname = \"a\"\r\n";
    let p = preview(lf_first, &[Change::new("node.name", "b")]).expect("preview runs");
    assert_eq!(p.text(), "schema_version = 1\n[node]\nname = \"b\"\n");
}

#[test]
fn c_c1_unchanged_crlf_document_is_returned_verbatim() {
    let base = crlf(LIST_BASE);
    let p = preview(&base, &[list(&["x", "y"])]).expect("preview runs");
    assert_eq!(p.text(), base);
    assert_eq!(p.diff(), "");
}

// ---- E1.17: error types -----------------------------------------------------

fn library_error<T: std::error::Error + Send + Sync + 'static>() {}

/// Every public error type is a thread-safe `'static` `std::error::Error`.
#[test]
fn public_errors_are_send_sync_static() {
    library_error::<stratum_node_config::ValidationError>();
    library_error::<stratum_node_config::ValidationErrors>();
    library_error::<stratum_node_config::PreviewError>();
}
