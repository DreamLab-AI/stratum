//! E1.2 (controller side): the schema endpoint and the setup page read the
//! one schema table; the page escapes dynamic text and needs no inline code.

use serde_json::json;
use stratum_node_config::schema;

use crate::common::{admin, bind_with, initial_changes, Server};

/// E1.2: the schema endpoint serves the library's serialised table.
#[test]
fn e1_2_schema_endpoint_is_the_library_table() {
    let (_volume, server) = Server::fresh();
    let resp = server.get("/api/v1/config/schema");
    assert_eq!(resp.status, 200, "schema");
    assert_eq!(
        resp.header("content-type"),
        Some("application/json"),
        "json"
    );
    assert_eq!(
        resp.json(),
        serde_json::to_value(schema()).expect("serialise"),
        "same table"
    );
}

/// E1.2: the page lists every field with its default, description and
/// apply class, uses only same-origin assets, and the assets are typed.
#[test]
fn e1_2_setup_page_renders_every_field() {
    let (_volume, server) = Server::fresh();
    let resp = server.get("/setup");
    assert_eq!(resp.status, 200, "page");
    assert_eq!(
        resp.header("content-type"),
        Some("text/html; charset=utf-8"),
        "html"
    );
    let page = resp.text();
    for field in schema().fields() {
        assert!(
            page.contains(&format!("data-path=\"{}\"", field.path())),
            "field {}",
            field.path()
        );
        let first_words: String = field
            .description()
            .split_whitespace()
            .take(4)
            .collect::<Vec<_>>()
            .join(" ")
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&#39;");
        assert!(
            page.contains(&first_words),
            "description of {}",
            field.path()
        );
        assert!(
            page.contains(field.apply_class().as_str()),
            "class of {}",
            field.path()
        );
    }
    assert!(
        page.contains(&server.node_did.to_string()),
        "node DID shown"
    );
    assert!(page.contains("unconfigured"), "status shown");
    assert!(page.contains("stratum"), "commands area present");
    assert!(
        !page.contains("<script>") && !page.contains(" style=") && !page.contains(" onclick="),
        "no inline script or style"
    );
    assert!(
        !page.contains("http://") || page.contains(&format!("data-host=\"{}\"", server.host())),
        "no external resource"
    );
    let js = server.get("/setup/setup.js");
    assert_eq!(
        js.header("content-type"),
        Some("text/javascript; charset=utf-8"),
        "script type"
    );
    assert!(
        js.text().contains("/api/v1/config/preview"),
        "script calls preview"
    );
    assert!(!js.text().contains("innerHTML"), "script writes text only");
    let css = server.get("/setup/setup.css");
    assert_eq!(
        css.header("content-type"),
        Some("text/css; charset=utf-8"),
        "style type"
    );
}

/// The page escapes the node name, the one piece of operator text it shows.
#[test]
fn setup_page_escapes_dynamic_text() {
    let (volume, server) = Server::fresh();
    let mut changes = initial_changes(&volume);
    changes.as_array_mut().expect("array")[1] =
        json!({"path": "node.name", "value": "<b>x</b>&\"'"});
    bind_with(&server, &admin(), &changes);
    let page = server.get("/setup").text();
    assert!(!page.contains("<b>x</b>"), "raw markup absent");
    assert!(
        page.contains("&lt;b&gt;x&lt;/b&gt;&amp;&quot;&#39;"),
        "escaped name present"
    );
    let evil = server.send(&crate::common::Req::get("/setup").host("localhost:1"));
    assert!(
        evil.text().contains("data-host=\"localhost:1\""),
        "host shown as validated"
    );
}
