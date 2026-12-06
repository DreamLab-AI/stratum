//! `GET /setup`: one HTML page rendered from the schema table, with its
//! script and stylesheet served from same-origin routes so the fixed
//! `default-src 'self'` policy needs no inline exception. The page never
//! handles a private key; it previews changes and prints the `stratum`
//! commands that claim and apply.
//!
//! The page is unauthenticated, so it shows nothing from the current
//! configuration and no absolute path (round 3 review A30 and X1): only the
//! schema (each field's default, description and apply class), the node
//! DID, the status, the head revision number and, while unbound, the token
//! file's name relative to the state directory. The printed commands use
//! the placeholders `ADMIN_KEY_FILE` and `STATE_DIR`.

use std::fmt::Write as _;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use stratum_node_config::{schema, FieldDescriptor, Value, ValueType};
use stratum_node_core::UnixTime;

use super::context::RequestCtx;
use super::error::ApiError;
use crate::server::App;
use crate::token::BOOTSTRAP_TOKEN_FILE_NAME;

/// Escapes text for HTML element content and quoted attribute values.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn typed(body: &'static str, content_type: &'static str) -> Response {
    let mut response = (StatusCode::OK, body).into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

pub(super) async fn script() -> Response {
    typed(SCRIPT, "text/javascript; charset=utf-8")
}

pub(super) async fn stylesheet() -> Response {
    typed(STYLESHEET, "text/css; charset=utf-8")
}

/// `GET /favicon.ico`: browsers ask for it unprompted, and a 404 shows as an
/// error in the console. There is no icon to serve, so the answer is an
/// empty 204 (the policy layer adds the same security headers as elsewhere).
pub(super) async fn favicon() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

fn kind(field: &FieldDescriptor) -> &'static str {
    match field.value_type() {
        ValueType::Boolean => "boolean",
        ValueType::Integer { .. } => "integer",
        ValueType::StringList => "list",
        _ => "string",
    }
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::StringList(items) => items.join("\n"),
        other => other.to_string(),
    }
}

fn input(field: &FieldDescriptor) -> String {
    let default = field.default_value();
    let id = escape(field.path());
    match kind(field) {
        "boolean" => {
            let on = default.as_bool().unwrap_or(false);
            let (t, f) = if on {
                (" selected", "")
            } else {
                ("", " selected")
            };
            format!(
                "<select class=\"value\" id=\"v-{id}\"><option value=\"false\"{f}>false</option><option value=\"true\"{t}>true</option></select>"
            )
        }
        "integer" => format!(
            "<input class=\"value\" id=\"v-{id}\" type=\"number\" value=\"{}\">",
            escape(&plain(&default))
        ),
        "list" => format!(
            "<textarea class=\"value\" id=\"v-{id}\" rows=\"3\">{}</textarea>",
            escape(&plain(&default))
        ),
        _ => format!(
            "<input class=\"value\" id=\"v-{id}\" type=\"text\" value=\"{}\">",
            escape(&plain(&default))
        ),
    }
}

fn field_section(out: &mut String, field: &FieldDescriptor) {
    let path = escape(field.path());
    let _ = write!(
        out,
        "<section class=\"field\" data-path=\"{path}\" data-kind=\"{kind}\">\
         <h3><label><input type=\"checkbox\" class=\"include\"> <code>{path}</code></label></h3>\
         <p class=\"desc\">{desc}</p>\
         <p class=\"meta\">Default: <code>{default}</code> · Apply class: <strong>{class}</strong>{secret}</p>\
         {input}</section>",
        kind = kind(field),
        desc = escape(field.description()),
        default = escape(&field.default_value().to_string()),
        class = escape(field.apply_class().as_str()),
        secret = if field.is_secret_ref() {
            " · secret reference"
        } else {
            ""
        },
        input = input(field),
    );
}

/// `GET /setup`.
///
/// Shows no current configuration value and no absolute path; see the
/// module documentation.
pub(super) fn page(app: &App, ctx: &RequestCtx, _now: UnixTime) -> Result<Response, ApiError> {
    let core = app.core();
    let head = core
        .store
        .head_revision()
        .map_err(|e| ApiError::internal(&e))?;
    let bound = core
        .store
        .administrator()
        .map_err(|e| ApiError::internal(&e))?
        .is_some();
    drop(core);
    let status = if bound { "ready" } else { "unconfigured" };
    let token_row = if bound {
        String::new()
    } else {
        format!(
            "<dt>Bootstrap token</dt><dd><code>{}</code> in the node's state directory \
             (<code>stratumd serve --state-dir</code>)</dd>",
            escape(BOOTSTRAP_TOKEN_FILE_NAME)
        )
    };
    let mut html = String::with_capacity(16 * 1024);
    let _ = write!(
        html,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Stratum setup</title><link rel=\"stylesheet\" href=\"/setup/setup.css\"></head>\
         <body data-head=\"{head}\" data-bound=\"{bound}\" data-host=\"{host}\" data-token-file=\"{token}\">\
         <h1>Stratum node setup</h1>\
         <dl class=\"status\"><dt>Node</dt><dd><code>{did}</code></dd>\
         <dt>Status</dt><dd id=\"status\">{status}</dd>\
         <dt>Head revision</dt><dd>{head}</dd>{token_row}</dl>\
         <p class=\"note\">This page never handles a private key. Choose the fields to set, preview the change, \
         then run the printed <code>stratum</code> commands on a machine that holds the administrator key.</p>\
         <form id=\"fields\">",
        host = escape(&ctx.host),
        token = escape(BOOTSTRAP_TOKEN_FILE_NAME),
        did = escape(&app.node_did.to_string()),
        token_row = token_row,
    );
    for field in schema().fields() {
        field_section(&mut html, field);
    }
    html.push_str(
        "</form><p><button type=\"button\" id=\"preview\">Preview</button> \
         Strictest apply class: <strong id=\"strictest\">none</strong></p>\
         <h2>Diff</h2><pre id=\"diff\"></pre><h2>Problems</h2><ul id=\"errors\"></ul>\
         <h2>Commands</h2><pre id=\"commands\"></pre>\
         <script src=\"/setup/setup.js\"></script></body></html>",
    );
    let mut response = (StatusCode::OK, html).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    Ok(response)
}

const STYLESHEET: &str = "\
body{font-family:system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem;color:#1b1b1b}\
code,pre{font-family:ui-monospace,monospace}\
pre{background:#f4f4f4;padding:.75rem;overflow-x:auto;white-space:pre-wrap}\
dl.status{display:grid;grid-template-columns:max-content minmax(0,1fr);gap:.25rem 1rem}\
dl.status dd{margin:0;min-width:0}\
code,dd{overflow-wrap:anywhere}\
dl.status dt{font-weight:600}\
section.field{border-top:1px solid #ddd;padding:.5rem 0}\
section.field h3{font-size:1rem;margin:.25rem 0}\
p.desc{margin:.25rem 0}\
p.meta{margin:.25rem 0;color:#555;font-size:.9rem}\
.value{width:100%;box-sizing:border-box}\
p.note{background:#fff8e1;padding:.5rem}\
";

const SCRIPT: &str = r##""use strict";
(function () {
  var body = document.body;
  var head = Number(body.dataset.head);
  var bound = body.dataset.bound === "true";
  var url = "http://" + body.dataset.host;
  var tokenFile = body.dataset.tokenFile;

  function collect() {
    var changes = [];
    document.querySelectorAll("section.field").forEach(function (section) {
      if (!section.querySelector("input.include").checked) { return; }
      var el = section.querySelector(".value");
      var kind = section.dataset.kind;
      var value;
      if (kind === "boolean") { value = el.value === "true"; }
      else if (kind === "integer") { value = Number(el.value); }
      else if (kind === "list") {
        value = el.value.split("\n").map(function (x) { return x.trim(); })
          .filter(function (x) { return x.length > 0; });
      } else { value = el.value; }
      changes.push({ path: section.dataset.path, value: value });
    });
    return changes;
  }

  function quote(text) { return "'" + String(text).replace(/'/g, "'\\''") + "'"; }

  // `stratum --set path=value` syntax: booleans and integers as written,
  // strings as given, lists comma-separated.
  function plain(value) {
    if (Array.isArray(value)) { return value.join(","); }
    return String(value);
  }

  function setArgs(changes) {
    return changes.map(function (c) {
      return " --set " + quote(c.path + "=" + plain(c.value));
    }).join("");
  }

  function commands(changes) {
    var lines = [];
    if (!bound) {
      lines.push("# Claim this node and commit the initial configuration");
      lines.push("# (STATE_DIR is the node's state directory, ADMIN_KEY_FILE the administrator key):");
      lines.push("stratum setup --url " + url + " --key-file ADMIN_KEY_FILE --token-file " + quote("STATE_DIR/" + tokenFile) + setArgs(changes));
    } else {
      lines.push("# Apply the change as the administrator:");
      lines.push("stratum config apply --url " + url + " --key-file ADMIN_KEY_FILE" + setArgs(changes));
    }
    lines.push("# Check the node:");
    lines.push("stratum status --url " + url);
    return lines.join("\n");
  }

  function show(id, text) { document.getElementById(id).textContent = text; }

  function addItem(list, text) {
    var item = document.createElement("li");
    item.textContent = text;
    list.appendChild(item);
  }

  // Set when a preview found problems with the values: the printed commands
  // would carry those values, so they are replaced by a notice until the next
  // edit. A refused preview (401 once the node is claimed) is not a problem
  // with the values, so it leaves the commands in place.
  var blocked = false;

  function refresh() {
    if (blocked) {
      show("commands", "(fix the problems above, then preview again)");
    } else {
      show("commands", commands(collect()));
    }
  }

  function edited() {
    if (blocked) {
      blocked = false;
      document.getElementById("errors").replaceChildren();
      show("diff", "");
    }
    refresh();
  }

  document.getElementById("fields").addEventListener("change", edited);
  document.getElementById("fields").addEventListener("input", edited);
  refresh();

  document.getElementById("preview").addEventListener("click", function () {
    var changes = collect();
    var errors = document.getElementById("errors");
    errors.replaceChildren();
    blocked = false;
    fetch("/api/v1/config/preview", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ base_revision: head, changes: changes })
    }).then(function (resp) {
      return resp.json().then(function (data) { return { resp: resp, data: data }; });
    }).then(function (r) {
      if (!r.resp.ok) {
        show("diff", "");
        var err = r.data.error || {};
        var hint = r.resp.status === 401 ? " (after binding, preview with the stratum command)" : "";
        addItem(errors, (err.message || "request failed") + hint);
        (err.errors || []).forEach(function (e) {
          addItem(errors, (e.path ? e.path + ": " : "") + e.message);
        });
        blocked = (err.errors || []).length > 0;
        refresh();
        return;
      }
      show("diff", r.data.diff || "(no change)");
      show("strictest", r.data.strictest_apply_class || "none");
      r.data.errors.forEach(function (e) {
        addItem(errors, (e.path ? e.path + ": " : "") + e.message);
      });
      blocked = r.data.errors.length > 0;
      refresh();
    }).catch(function () { show("diff", "preview failed"); });
  });
})();
"##;
