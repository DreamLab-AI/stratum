//! Regression tests for the step-1 cross-vendor code review of this crate
//! (Part 3 findings P3.1 to P3.3 and note N2; N3 is in `size_limit.rs`)
//! and the round-2 review's list-editor findings C2.1 to C2.5. The model
//! those follow is checked as a property in `list_edit_properties.rs`.
//! Most of these failed before their fix; the rest guard the new code paths
//! against over-rejection or regression. The evidence report lists which.

mod common;

use common::{
    encode, encode_with_nonzero_padding, payload_of, pq, pq_recipients, CLASSICAL_RECIPIENT,
};
use stratum_node_config::{
    preview, schema, Change, ConfigDocument, ValidationError, ValidationErrorKind, Value,
};

const RECIPIENTS: &str = "backup.age_recipients";

/// Parses `body` after a valid `schema_version` line and returns the errors.
fn errors_for(body: &str) -> Vec<ValidationError> {
    let text = format!("schema_version = 1\n{body}");
    match ConfigDocument::parse(&text) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.into_vec(),
    }
}

fn recipients_body(list: &[&str]) -> String {
    let quoted: Vec<String> = list.iter().map(|r| format!("{r:?}")).collect();
    format!("[backup]\nage_recipients = [{}]\n", quoted.join(", "))
}

/// Returns the single `backup.age_recipients` error message for `list`.
fn recipient_error(list: &[&str]) -> String {
    let errors = errors_for(&recipients_body(list));
    assert_eq!(errors.len(), 1, "one error expected, got {errors:?}");
    assert_eq!(errors[0].path(), Some(RECIPIENTS), "path");
    assert_eq!(errors[0].kind(), ValidationErrorKind::InvalidValue, "kind");
    errors[0].message().to_owned()
}

// ---- P3.1: post-quantum age recipients only ------------------------------

#[test]
fn p3_1_real_post_quantum_recipients_are_accepted() {
    let all = pq_recipients();
    assert_eq!(all.len(), 4, "fixture holds four recipients");
    for r in &all {
        assert!(r.starts_with("age1pq1"), "fixture prefix");
        assert_eq!(r.len(), 1959, "fixture length");
    }
    let errors = errors_for(&recipients_body(&all));
    assert!(
        errors.is_empty(),
        "real recipients must validate: {errors:?}"
    );
}

#[test]
fn p3_1_classical_recipient_is_refused_as_not_post_quantum() {
    let msg = recipient_error(&[pq(0), CLASSICAL_RECIPIENT]);
    assert_eq!(
        msg,
        "entry 2 is a classical age recipient; a post-quantum recipient beginning with \"age1pq1\" is required",
        "classical message"
    );
}

#[test]
fn p3_1_review_reproducers_are_refused() {
    let not_pq = "entry 1 must be a post-quantum age recipient beginning with \"age1pq1\"";
    for (bad, want) in [
        ("age1x", not_pq),
        ("age1not-a-valid-recipient", not_pq),
        ("age1\n", not_pq),
        (
            "age1pq1notbech32",
            "entry 1 is not a valid post-quantum age recipient: invalid bech32 encoding",
        ),
    ] {
        assert_eq!(recipient_error(&[bad]), want, "{bad:?}");
    }
}

#[test]
fn p3_1_other_recipient_types_are_refused() {
    let payload = payload_of(pq(0));
    // Same payload under the tagged-pq and a plugin HRP: right length and
    // checksum, wrong recipient type.
    for hrp in ["age1tagpq", "age1yubikey"] {
        let other = encode(hrp, &payload);
        let msg = recipient_error(&[&other]);
        assert_eq!(
            msg, "entry 1 must be a post-quantum age recipient beginning with \"age1pq1\"",
            "{hrp}"
        );
    }
    let msg = recipient_error(&["ssh-ed25519 AAAA"]);
    assert_eq!(
        msg, "entry 1 must be a post-quantum age recipient beginning with \"age1pq1\"",
        "ssh key"
    );
}

#[test]
fn p3_1_bad_checksum_is_refused() {
    let good = pq(1);
    // Flip one data character (keep it in the bech32 alphabet).
    let mut bytes = good.as_bytes().to_vec();
    let i = 100;
    bytes[i] = if bytes[i] == b'q' { b'p' } else { b'q' };
    let flipped = String::from_utf8(bytes).expect("ascii");
    let msg = recipient_error(&[&flipped]);
    assert_eq!(
        msg, "entry 1 is not a valid post-quantum age recipient: bad bech32 checksum",
        "checksum"
    );
}

#[test]
fn p3_1_uppercase_and_mixed_case_are_refused() {
    let upper = pq(0).to_uppercase();
    let msg = recipient_error(&[&upper]);
    assert_eq!(msg, "entry 1 must be lowercase", "uppercase");
    let mut mixed = pq(0).to_owned();
    mixed.replace_range(10..11, &mixed[10..11].to_uppercase());
    let msg = recipient_error(&[&mixed]);
    assert_eq!(msg, "entry 1 must be lowercase", "mixed case");
}

#[test]
fn p3_1_wrong_payload_length_is_refused() {
    let payload = payload_of(pq(2));
    assert_eq!(payload.len(), 1216, "x-wing public key length");
    let short = encode("age1pq", &payload[..1215]);
    let mut long_payload = payload.clone();
    long_payload.push(0);
    let long = encode("age1pq", &long_payload);
    let x25519_only = encode("age1pq", &payload[1184..]);
    for (name, r) in [("1215", short), ("1217", long), ("32", x25519_only)] {
        let msg = recipient_error(&[&r]);
        assert_eq!(
            msg, "entry 1 is not a valid post-quantum age recipient: key must be 1216 bytes",
            "{name}-byte payload"
        );
    }
    // A correctly re-encoded full payload is still accepted.
    let same = encode("age1pq", &payload);
    assert_eq!(same, pq(2), "re-encoding is canonical");
}

#[test]
fn p3_1_non_zero_padding_is_refused() {
    let alias = encode_with_nonzero_padding(&payload_of(pq(3)));
    assert_ne!(alias, pq(3), "alias differs textually");
    let msg = recipient_error(&[&alias]);
    assert_eq!(
        msg, "entry 1 is not a valid post-quantum age recipient: non-zero padding bits",
        "padding"
    );
}

#[test]
fn p3_1_schema_description_requires_post_quantum() {
    let d = schema().field(RECIPIENTS).expect("field").description();
    assert!(d.contains("post-quantum"), "description: {d}");
    assert!(d.contains("age1pq1"), "description: {d}");
    assert!(!d.contains("X25519 recipient"), "description: {d}");
}

// ---- P3.2: comments inside an edited array -------------------------------

fn commented_base() -> String {
    format!(
        "schema_version = 1\n\n[backup]\nage_recipients = [\n    # Primary recovery key.\n    \"{}\",\n    # Offline recovery key.\n    \"{}\",\n] # Keep this policy current.\n",
        pq(0),
        pq(1)
    )
}

fn edit_recipients(base: &str, list: &[&str]) -> String {
    let p = preview(base, &[Change::new(RECIPIENTS, Value::from(list))]).expect("preview");
    assert!(p.is_valid(), "edit must validate: {:?}", p.errors());
    p.text().to_owned()
}

#[test]
fn p3_2_replacing_an_element_keeps_survivor_comments() {
    let text = edit_recipients(&commented_base(), &[pq(0), pq(2)]);
    let want = format!(
        "schema_version = 1\n\n[backup]\nage_recipients = [\n    # Primary recovery key.\n    \"{}\",\n    \"{}\",\n] # Keep this policy current.\n",
        pq(0),
        pq(2)
    );
    assert_eq!(text, want, "replacement");
}

#[test]
fn p3_2_inserting_an_element_keeps_every_comment() {
    let text = edit_recipients(&commented_base(), &[pq(0), pq(2), pq(1)]);
    let want = format!(
        "schema_version = 1\n\n[backup]\nage_recipients = [\n    # Primary recovery key.\n    \"{}\",\n    \"{}\",\n    # Offline recovery key.\n    \"{}\",\n] # Keep this policy current.\n",
        pq(0),
        pq(2),
        pq(1)
    );
    assert_eq!(text, want, "insertion");
}

#[test]
fn p3_2_removing_an_element_drops_only_its_comment() {
    let text = edit_recipients(&commented_base(), &[pq(1)]);
    let want = format!(
        "schema_version = 1\n\n[backup]\nage_recipients = [\n    # Offline recovery key.\n    \"{}\",\n] # Keep this policy current.\n",
        pq(1)
    );
    assert_eq!(text, want, "removal");
}

#[test]
fn p3_2_clearing_keeps_the_outer_comment() {
    let text = edit_recipients(&commented_base(), &[]);
    let want = "schema_version = 1\n\n[backup]\nage_recipients = [] # Keep this policy current.\n";
    assert_eq!(text, want, "clearing");
}

#[test]
fn p3_2_comment_before_the_closing_bracket_belongs_to_the_array() {
    let base = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\n  \"{}\",\n  # Add the second key here.\n]\n",
        pq(0)
    );
    let text = edit_recipients(&base, &[pq(0), pq(1)]);
    let want = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\n  \"{}\",\n  \"{}\",\n  # Add the second key here.\n]\n",
        pq(0),
        pq(1)
    );
    assert_eq!(text, want, "trailing comment kept on insertion");
    let text = edit_recipients(&base, &[]);
    let want =
        "schema_version = 1\n[backup]\nage_recipients = [\n  # Add the second key here.\n]\n";
    assert_eq!(text, want, "trailing comment kept on clearing");
}

#[test]
fn p3_2_without_a_trailing_comma_the_closing_space_stays_at_the_end() {
    let base = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\n    \"{}\",\n    # Second key.\n    \"{}\"\n]\n",
        pq(0),
        pq(1)
    );
    let text = edit_recipients(&base, &[pq(1), pq(2)]);
    let want = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\n    # Second key.\n    \"{}\",\n    \"{}\"\n]\n",
        pq(1),
        pq(2)
    );
    assert_eq!(text, want, "closing newline follows the new last element");
}

/// `comma` is `","` for a trailing comma after the last element, or `""`.
fn same_line_base(comma: &str) -> String {
    format!(
        "schema_version = 1\n[backup]\nage_recipients = [\n    \"{}\", # primary\n    \"{}\"{comma} # offline\n]\n",
        pq(0),
        pq(1)
    )
}

fn recipients_doc(inner: &str) -> String {
    format!("schema_version = 1\n[backup]\nage_recipients = [{inner}]\n")
}

#[test]
fn p3_2_same_line_comment_moves_with_its_element_on_removal() {
    let text = edit_recipients(&same_line_base(","), &[pq(0)]);
    let want = recipients_doc(&format!("\n    \"{}\", # primary\n", pq(0)));
    assert_eq!(text, want, "second removed");
    let text = edit_recipients(&same_line_base(","), &[pq(1)]);
    let want = recipients_doc(&format!("\n    \"{}\", # offline\n", pq(1)));
    assert_eq!(text, want, "first removed");
}

#[test]
fn p3_2_same_line_comment_stays_put_on_insertion() {
    let text = edit_recipients(&same_line_base(","), &[pq(0), pq(2), pq(1)]);
    let want = recipients_doc(&format!(
        "\n    \"{}\", # primary\n    \"{}\",\n    \"{}\", # offline\n",
        pq(0),
        pq(2),
        pq(1)
    ));
    assert_eq!(text, want, "inserted between");
}

#[test]
fn p3_2_same_line_comment_without_a_trailing_comma() {
    let text = edit_recipients(&same_line_base(""), &[pq(0), pq(1), pq(2)]);
    let want = recipients_doc(&format!(
        "\n    \"{}\", # primary\n    \"{}\", # offline\n    \"{}\"\n",
        pq(0),
        pq(1),
        pq(2)
    ));
    assert_eq!(text, want, "appended after the commented last element");
    let text = edit_recipients(&same_line_base(""), &[pq(0)]);
    let want = recipients_doc(&format!("\n    \"{}\" # primary\n", pq(0)));
    assert_eq!(text, want, "commented last element removed");
}

#[test]
fn p3_2_comment_on_the_opening_bracket_line_stays() {
    let base = recipients_doc(&format!(" # keystore recipients\n    \"{}\",\n", pq(0)));
    let text = edit_recipients(&base, &[pq(1)]);
    let want = recipients_doc(&format!(" # keystore recipients\n    \"{}\",\n", pq(1)));
    assert_eq!(
        text, want,
        "opening comment kept when its first element is replaced"
    );
}

#[test]
fn p3_2_single_line_arrays_stay_single_line() {
    let base = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\"{}\", \"{}\"] # two keys\n",
        pq(0),
        pq(1)
    );
    let text = edit_recipients(&base, &[pq(1), pq(2)]);
    let want = format!(
        "schema_version = 1\n[backup]\nage_recipients = [\"{}\", \"{}\"] # two keys\n",
        pq(1),
        pq(2)
    );
    assert_eq!(text, want, "single-line edit");
}

// ---- P3.3: canonical IPv6 origins ----------------------------------------

fn origin_errors(origin: &str) -> Vec<ValidationError> {
    errors_for(&format!("[node]\ncanonical_origin = {origin:?}\n"))
}

#[test]
fn p3_3_non_canonical_ipv6_origins_are_refused() {
    for origin in [
        "https://[ABCD::1]",
        "https://[2001:DB8::1]",
        "https://[2001:db8:0:0:0:0:0:1]",
        "https://[2001:0db8::1]",
        "https://[2001:db8::1:1:1:1:1]",
        "https://[2001:db8:0:0:1:0:0:1]",
    ] {
        let errors = origin_errors(origin);
        assert_eq!(errors.len(), 1, "{origin} must be refused: {errors:?}");
        assert_eq!(
            errors[0].message(),
            "must write the ipv6 address in canonical lowercase form (rfc 5952)",
            "{origin}"
        );
    }
}

#[test]
fn p3_3_canonical_ipv6_origins_are_accepted() {
    for origin in [
        "https://[2001:db8::1]",
        "https://[2001:db8:0:1:1:1:1:1]",
        "https://[2001:db8::1:0:0:1]:8443",
        "https://[abcd::1]",
    ] {
        let errors = origin_errors(origin);
        assert!(errors.is_empty(), "{origin} must validate: {errors:?}");
    }
}

// ---- N2: syntax errors never echo input ----------------------------------

const MARKER: &str = "custody:MARKER-7f3a9c";

fn malformed_secret_text() -> String {
    format!("schema_version = 1\n[secrets]\npod_admin_key_ref = \"{MARKER}\nx = 1\n")
}

#[test]
fn n2_syntax_error_has_a_controlled_message() {
    let errors = ConfigDocument::parse(&malformed_secret_text()).expect_err("syntax");
    let e = errors.iter().next().expect("one error");
    assert_eq!(e.kind(), ValidationErrorKind::Syntax, "kind");
    assert_eq!(e.message(), "invalid toml at line 3, column 43", "message");
}

#[test]
fn n2_syntax_error_never_shows_a_secret_reference() {
    let text = malformed_secret_text();
    let errors = ConfigDocument::parse(&text).expect_err("syntax");
    let json = serde_json::to_string(&errors).expect("json");
    for shown in [errors.to_string(), format!("{errors:?}"), json] {
        assert!(!shown.contains("MARKER"), "parse leaked: {shown}");
    }

    let err = preview(&text, &[Change::new("node.name", "a")]).expect_err("syntax");
    for shown in [err.to_string(), format!("{err:?}")] {
        assert!(!shown.contains("MARKER"), "preview error leaked: {shown}");
    }

    // An edit whose result is malformed is impossible through `Change`, so
    // check the serialised preview of a valid base with a bad secret value
    // reports a value-free rule error.
    let p = preview(
        "schema_version = 1\n",
        &[Change::new("secrets.pod_admin_key_ref", "custody:MARKER 1")],
    )
    .expect("preview");
    let json = serde_json::to_value(&p).expect("json");
    let errors = json["errors"].to_string();
    assert!(
        !errors.contains("MARKER"),
        "preview errors leaked: {errors}"
    );
}

// ---- Round 2, C2: the list editor's comment ownership --------------------
//
// The reviewer's reproducers, run through `preview` on `backup.age_recipients`
// with short placeholder values. The values are not valid recipients, so the
// preview reports errors; only the edited text is under test here.

/// Applies `list` to a document whose `age_recipients` array is `array` and
/// returns the edited array text (everything after `age_recipients = `).
fn edit_array_text(array: &str, list: &[&str]) -> String {
    let base = format!("schema_version = 1\n[backup]\nage_recipients = {array}\n");
    let p = preview(&base, &[Change::new(RECIPIENTS, Value::from(list))]).expect("preview");
    let prefix = "schema_version = 1\n[backup]\nage_recipients = ";
    let text = p.text();
    assert!(
        text.starts_with(prefix),
        "layout outside the array changed: {text:?}"
    );
    let parsed: toml_edit::DocumentMut = text.parse().expect("edited text parses");
    let got: Vec<&str> = parsed["backup"]["age_recipients"]
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("string"))
        .collect();
    assert_eq!(got, list, "edited values");
    text[prefix.len()..].trim_end_matches('\n').to_owned()
}

#[test]
fn c2_1_filling_an_empty_array_keeps_its_comments_once() {
    let got = edit_array_text("[ # opening\n # closing\n]", &["X"]);
    assert_eq!(got, "[ # opening\n \"X\",\n # closing\n]", "fill");
}

#[test]
fn c2_1_filling_an_empty_single_line_array() {
    assert_eq!(
        edit_array_text("[]", &["X", "Y"]),
        "[\"X\", \"Y\"]",
        "empty"
    );
    assert_eq!(edit_array_text("[ ]", &["X"]), "[\"X\" ]", "spaced");
    assert_eq!(
        edit_array_text("[\n]", &["X"]),
        "[\n    \"X\",\n]",
        "multiline without comments"
    );
}

#[test]
fn c2_2_removing_an_element_keeps_a_following_head_on_its_own_line() {
    let got = edit_array_text("[\"A\", \"B\",\n# C head\n\"C\",\n]", &["A", "C"]);
    assert_eq!(
        got, "[\"A\",\n# C head\n\"C\",\n]",
        "C's head stays above C"
    );
}

#[test]
fn c2_2_removing_an_element_keeps_the_closing_comment_on_its_own_line() {
    let got = edit_array_text("[\"A\", \"B\", # bb\n# closing\n]", &["A"]);
    assert_eq!(
        got, "[\"A\",\n# closing\n]",
        "closing comment stays the array's"
    );
}

#[test]
fn c2_2_removing_the_first_element_keeps_the_next_head_off_the_opening_line() {
    let got = edit_array_text("[\"A\",\n# B head\n\"B\"]", &["B"]);
    assert_eq!(
        got, "[\n# B head\n\"B\"]",
        "B's head is not moved onto the [ line"
    );
}

#[test]
fn c2_2_a_second_edit_does_not_remove_a_misattached_comment() {
    // After the first edit `# C head` must still belong to C, so removing A
    // next must keep it.
    let first = edit_array_text("[\"A\", \"B\",\n# C head\n\"C\",\n]", &["A", "C"]);
    let second = edit_array_text(&first, &["C"]);
    assert_eq!(second, "[\n# C head\n\"C\",\n]", "second edit");
}

#[test]
fn c2_3_reordering_moves_each_element_with_its_comments() {
    let got = edit_array_text("[\n \"A\", # aa\n \"B\", # bb\n]", &["B", "A"]);
    assert_eq!(got, "[\n \"B\", # bb\n \"A\", # aa\n]", "reorder");
}

#[test]
fn c2_3_reordering_moves_head_comments_too() {
    let got = edit_array_text(
        "[\n    # about A\n    \"A\",\n    # about B\n    \"B\", # bb\n]",
        &["B", "A"],
    );
    assert_eq!(
        got, "[\n    # about B\n    \"B\", # bb\n    # about A\n    \"A\",\n]",
        "reorder with heads"
    );
}

#[test]
fn c2_3_duplicates_match_the_first_unmatched_occurrence() {
    let got = edit_array_text(
        "[\n \"A\", # first\n \"A\", # second\n \"B\",\n]",
        &["B", "A"],
    );
    assert_eq!(got, "[\n \"B\",\n \"A\", # first\n]", "first A kept");
}

#[test]
fn c2_4_clearing_removes_element_comments_with_their_elements() {
    // `# only comment` is on A's line, so it belongs to A and goes with it.
    let got = edit_array_text("[\n \"A\", # only comment\n]", &[]);
    assert_eq!(got, "[]", "clear");
}

#[test]
fn c2_4_clearing_keeps_the_array_comments() {
    let got = edit_array_text("[ # opening\n \"A\", # aa\n # closing\n]", &[]);
    assert_eq!(
        got, "[ # opening\n # closing\n]",
        "clear keeps array comments"
    );
}

#[test]
fn c2_5_unchanged_list_is_byte_identical() {
    let got = edit_array_text("[ \"A\",\t\"B\" ]", &["A", "B"]);
    assert_eq!(got, "[ \"A\",\t\"B\" ]", "unchanged");
}

#[test]
fn c2_5_single_line_spacing_is_positional() {
    let got = edit_array_text("[ \"A\",\t\"B\" ]", &["A", "B", "C"]);
    assert_eq!(got, "[ \"A\",\t\"B\",\t\"C\" ]", "append");
    let got = edit_array_text("[ \"A\",\t\"B\" ]", &["B", "A"]);
    assert_eq!(got, "[ \"B\",\t\"A\" ]", "reorder");
}
