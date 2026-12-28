use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_stratum-page-evidence");

/// Run the checker on `html` from standard input; return its status and report.
fn stdin(html: &str) -> (i32, Value) {
    let mut child = Command::new(BIN)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(html.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let report = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), report)
}

fn faq_page(body: &str, data: &str) -> String {
    format!(
        r#"<html lang="en"><title>Help</title><script type="application/ld+json">{data}</script><h2>Who?</h2>{body}"#
    )
}

#[test]
fn static_faq_evidence_excludes_hidden_and_non_content_markup() {
    let faq = json!({"@graph":[{"@type":["FAQPage"],"mainEntity":[
        {"name":"Who?","acceptedAnswer":{"text":"<p>A &amp; B</p>"}}]}]})
    .to_string();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.html");
    std::fs::write(&file, faq_page("<p>A &amp; <b>B</b></p>", &faq)).unwrap();
    let out = Command::new(BIN).arg(&file).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["questions"], 1);
    assert_eq!(report["title"], "Help");
    assert_eq!(report["language"], "en");
    assert_eq!(report["blocks"], 1);

    let (status, hidden) = stdin(&faq_page(
        "<div hidden>A & B</div><template>A & B</template><script>A & B</script>",
        &faq,
    ));
    assert_eq!(status, 1);
    assert_eq!(
        hidden["issues"],
        json!(["Question 1 answer missing or unmatched in body"])
    );
    let (status, invalid) = stdin(&faq_page("", "{"));
    assert_eq!(status, 1);
    assert_eq!(invalid["issues"], json!(["Invalid JSON-LD block 1"]));
    let (status, empty) = stdin(&faq_page("", "{}"));
    assert_eq!(status, 0);
    assert_eq!(empty["questions"], 0);
}

#[test]
fn faq_shapes_are_reported_and_numbered_across_blocks() {
    let page = r#"<body><p>Why?</p><p>Because.</p>
        <script type="application/ld+json">{"@type":"https://schema.org/FAQPage","mainEntity":
          [{"name":"Why?","acceptedAnswer":[{"text":"Because."},{"text":"Not here"}]},{"name":"Why?"}]}</script>
        <script type=" Application/LD+JSON ">[{"@type":"http://schema.org/FAQPage"}, 5, "x", null]</script>
        <script type="application/ld+json">{"@type":"Article","mainEntity":[{"name":"Absent"}]}</script>"#;
    let (status, report) = stdin(page);
    assert_eq!(status, 1);
    assert_eq!(report["blocks"], 3);
    assert_eq!(report["questions"], 2);
    assert_eq!(
        report["issues"],
        json!([
            "Question 1 answer missing or unmatched in body",
            "Question 2 has no accepted answer",
            "FAQPage has no questions",
            "Expected JSON-LD object",
            "Expected JSON-LD object",
            "Expected JSON-LD object"
        ])
    );
}

#[test]
fn reads_static_indexing_signals_without_executing_scripts() {
    let (status, report) = stdin(
        r#"<meta name="Robots" content="follow"><meta name="robots" content="NONE"><meta name="viewport" content="width=device-width"><h1>One</h1><h1></h1><script>throw Error()</script>"#,
    );
    assert_eq!(status, 0);
    assert_eq!(report["noindex"], true);
    assert_eq!(report["viewport"], true);
    assert_eq!(report["h1"], 1);
}

#[test]
fn main_text_excludes_decoration_and_counts_utf16_units() {
    let (status, report) = stdin(
        r#"<h1>First heading</h1><main>Hello <svg>logo</svg><span aria-hidden="true">noise</span>World</main>"#,
    );
    assert_eq!(status, 0);
    assert_eq!(report["first_heading"], "First heading");
    assert_eq!(report["text_length"], 11);
    // One astral character is two UTF-16 units, as a browser counts length.
    let (_, astral) = stdin("<main>a\u{1F600}</main>");
    assert_eq!(astral["text_length"], 3);
}

#[test]
fn head_fields_and_the_shape_of_the_report() {
    let (status, report) = stdin(
        r#"<!doctype html><html lang="en-GB"><head><title> A   title </title>
        <link rel="canonical" href="https://example.org/a"><meta name="description" content="About">
        </head><body><div id="root">x</div><template><h1>Inert</h1></template></body></html>"#,
    );
    assert_eq!(status, 0);
    assert_eq!(
        report,
        json!({"text_length":1,"first_heading":"","noindex":false,"viewport":false,"h1":0,
            "title":"A title","language":"en-GB","canonical":"https://example.org/a",
            "description":"About","blocks":0,"questions":0,"issues":[]})
    );
    let keys: Vec<&String> = report.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 12);
}

#[test]
fn a_page_without_a_body_is_reported() {
    let (status, report) = stdin(
        r#"<html><head><meta name="robots" content="max-snippet:-1, noindex"></head><frameset><frame></frameset></html>"#,
    );
    assert_eq!(status, 0);
    assert_eq!(report["noindex"], true);
    assert_eq!(report["text_length"], 0);
}

#[test]
fn usage_and_unreadable_input_exit_two() {
    for args in [vec![], vec!["a", "b"], vec!["/nonexistent/page.html"]] {
        let out = Command::new(BIN).args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
    }
}

/// The example page of the `answer-engine-review` skill reports what its
/// guide says it does.
#[test]
fn the_answer_review_example_page_has_no_issues() {
    let store = std::env::var_os("STRATUM_STORE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "../../skills/seo".into());
    let out = Command::new(BIN)
        .arg(store.join("answer-engine-review/examples/help.html"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["questions"], 1);
    assert_eq!(report["blocks"], 1);
    assert_eq!(report["issues"], json!([]));
    assert_eq!(report["noindex"], false);
    assert_eq!(report["language"], "en-GB");
    assert_eq!(report["canonical"], "https://example.org/help/exports");
}
