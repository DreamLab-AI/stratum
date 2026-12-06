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

/// Round 3 review A30 and X1: the unauthenticated page shows nothing from
/// the current configuration and no absolute path, before or after
/// binding. A configured node name (with markup in it) appears neither raw
/// nor escaped; the token file is named relative to the state directory;
/// the request's `Host` is still shown only as validated. Before the fix
/// the page showed the escaped node name and the token file's absolute
/// path.
#[test]
fn a30_setup_page_shows_no_configuration_and_no_absolute_path() {
    let (volume, server) = Server::fresh();
    let state_text = volume.state.to_str().expect("utf-8 path").to_owned();
    let volume_text = volume.dir.path().to_str().expect("utf-8 path").to_owned();

    let before = server.get("/setup").text();
    assert!(
        before.contains("data-token-file=\"bootstrap-token\""),
        "token file named relative to the state directory: {before}"
    );
    assert!(
        before.contains("<code>bootstrap-token</code> in the node's state directory"),
        "token file shown by name"
    );

    let mut changes = initial_changes(&volume);
    changes.as_array_mut().expect("array")[1] =
        json!({"path": "node.name", "value": "<b>a30-secret</b>&\"'"});
    bind_with(&server, &admin(), &changes);
    let after = server.get("/setup").text();

    for (when, page) in [("before binding", &before), ("after binding", &after)] {
        assert!(
            !page.contains("a30-secret"),
            "{when}: configured node name absent, raw or escaped"
        );
        assert!(
            !page.contains(&state_text) && !page.contains(&volume_text),
            "{when}: no absolute path ({state_text})"
        );
        assert!(
            !page.contains(volume.backups.to_str().expect("utf-8 path")),
            "{when}: configured backup directory absent"
        );
        assert!(
            page.contains(&server.node_did.to_string()),
            "{when}: node DID shown"
        );
    }
    assert!(after.contains(">ready<"), "status shown after binding");
    assert!(
        after.contains("<dt>Head revision</dt><dd>1</dd>"),
        "head revision shown after binding"
    );
    assert!(
        !after.contains("<dt>Bootstrap token</dt>"),
        "no token row once bound"
    );
    let js = server.get("/setup/setup.js").text();
    assert!(
        js.contains("quote(\"STATE_DIR/\" + tokenFile)"),
        "the printed setup command uses the STATE_DIR placeholder"
    );
    let evil = server.send(&crate::common::Req::get("/setup").host("localhost:1"));
    assert!(
        evil.text().contains("data-host=\"localhost:1\""),
        "host shown as validated"
    );
}

/// The phone-width overflow: the 70-character node DID has no break
/// opportunity, so the value column must be allowed to shrink and wrap.
#[test]
fn the_stylesheet_lets_long_values_wrap() {
    let (_volume, server) = Server::fresh();
    let css = server.get("/setup/setup.css").text();
    assert!(css.contains("minmax(0,1fr)"), "the value column may shrink");
    assert!(css.contains("overflow-wrap:anywhere"), "long values wrap");
}

/// The browser's unprompted icon request is answered with an empty 204 under
/// the same headers, not a 404 in the console.
#[test]
fn favicon_is_an_empty_204_with_the_security_headers() {
    let (_volume, server) = Server::fresh();
    let resp = server.get("/favicon.ico");
    assert_eq!(resp.status, 204, "no content");
    assert!(resp.text().is_empty(), "empty body");
    assert_eq!(
        resp.header("content-security-policy"),
        Some("default-src 'self'; frame-ancestors 'none'"),
        "CSP"
    );
    assert_eq!(
        resp.header("x-content-type-options"),
        Some("nosniff"),
        "nosniff"
    );
}

/// The printed commands carry the entered values, so a preview that finds
/// problems with them replaces the commands until the next edit, while a
/// refused preview (401 once claimed) leaves them alone.
#[test]
fn the_script_withholds_commands_only_for_problems_with_the_values() {
    let (_volume, server) = Server::fresh();
    let js = server.get("/setup/setup.js").text();
    assert!(js.contains("var blocked = false;"), "state starts clear");
    assert!(
        js.contains("blocked = (err.errors || []).length > 0;"),
        "a refusal without field errors does not hide the commands"
    );
    assert!(
        js.contains("blocked = r.data.errors.length > 0;"),
        "field errors from an accepted preview hide them"
    );
    assert!(
        js.contains("function edited()"),
        "an edit clears the notice"
    );
}

/// Without a viewport declaration a phone lays the page out at about 980px
/// and shrinks it, so the narrow-width rules never apply.
#[test]
fn the_page_declares_a_device_width_viewport() {
    let (_volume, server) = Server::fresh();
    let html = server.get("/setup").text();
    assert!(
        html.contains("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">"),
        "viewport meta"
    );
}
