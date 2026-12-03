//! Regression tests for note N3 of the step-1 cross-vendor code review:
//! `ConfigDocument::parse` and `preview` refuse input larger than
//! `MAX_DOCUMENT_BYTES` before parsing or diffing.

use stratum_node_config::{
    preview, Change, ConfigDocument, PreviewError, ValidationErrorKind, MAX_DOCUMENT_BYTES,
};

/// A valid document of exactly `len` bytes, padded with a comment.
fn padded_document(len: usize) -> String {
    let head = "schema_version = 1\n#";
    let tail = "\n";
    let fill = len - head.len() - tail.len();
    format!("{head}{}{tail}", "x".repeat(fill))
}

#[test]
fn n3_limit_is_256_kib() {
    assert_eq!(MAX_DOCUMENT_BYTES, 256 * 1024, "documented limit");
}

#[test]
fn n3_parse_accepts_the_limit_and_refuses_one_byte_more() {
    let at = padded_document(MAX_DOCUMENT_BYTES);
    assert_eq!(at.len(), MAX_DOCUMENT_BYTES, "fixture length");
    ConfigDocument::parse(&at).expect("a document at the limit parses");

    let over = padded_document(MAX_DOCUMENT_BYTES + 1);
    let errors = ConfigDocument::parse(&over).expect_err("over the limit");
    assert_eq!(errors.len(), 1, "one error");
    let e = errors.iter().next().expect("error");
    assert_eq!(e.kind(), ValidationErrorKind::TooLarge, "kind");
    assert_eq!(e.path(), None, "document-level");
    assert_eq!(
        e.message(),
        "document is larger than the 262144-byte limit",
        "message"
    );
}

#[test]
fn n3_preview_refuses_an_oversized_base() {
    let at = padded_document(MAX_DOCUMENT_BYTES);
    preview(&at, &[]).expect("base at the limit");
    let over = padded_document(MAX_DOCUMENT_BYTES + 1);
    let err = preview(&over, &[Change::new("node.name", "a")]).expect_err("too large");
    assert_eq!(
        err,
        PreviewError::TooLarge {
            limit: MAX_DOCUMENT_BYTES
        },
        "variant"
    );
    assert_eq!(
        err.to_string(),
        "document is larger than the 262144-byte limit",
        "message"
    );
}

#[test]
fn n3_preview_refuses_an_edit_that_grows_past_the_limit() {
    let huge = "a".repeat(MAX_DOCUMENT_BYTES);
    let err = preview("schema_version = 1\n", &[Change::new("node.name", huge)])
        .expect_err("edited text too large");
    assert_eq!(
        err,
        PreviewError::TooLarge {
            limit: MAX_DOCUMENT_BYTES
        },
        "variant"
    );
}
