//! The front page and its assets (web surface contract, section "Serving",
//! WS50 onward): what the gate embeds, what it answers at `/` and under
//! `/_stratum/assets/<build-id>/`, and the four properties that make it
//! tolerable for members' files to share the page's origin.
//!
//! Every test holds for whatever dist is embedded, a stand-in or the real
//! build: they assert properties of the files, never their bytes.

use std::net::SocketAddr;

use stratum_node_core::Sha256Digest;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use crate::common::{
    get_req, key, options, parse_reply, pk, send, send_raw, sign, sign_nonce, Behaviour, Harness,
    LogCapture, Reply, Upstream, HOST, ORIGIN, T0,
};

/// The dist as committed, in the order the build identifier hashes it.
const DIST: [(&str, &[u8]); 5] = [
    ("index.html", include_bytes!("../../web-dist/index.html")),
    ("app.css", include_bytes!("../../web-dist/app.css")),
    ("boot.js", include_bytes!("../../web-dist/boot.js")),
    (
        "stratum_web.js",
        include_bytes!("../../web-dist/stratum_web.js"),
    ),
    (
        "stratum_web_bg.wasm",
        include_bytes!("../../web-dist/stratum_web_bg.wasm"),
    ),
];

/// The four assets with the exact type each is served with.
const ASSETS: [(&str, &str); 4] = [
    ("app.css", "text/css; charset=utf-8"),
    ("boot.js", "text/javascript; charset=utf-8"),
    ("stratum_web.js", "text/javascript; charset=utf-8"),
    ("stratum_web_bg.wasm", "application/wasm"),
];

const TOKEN: &str = "{{assets}}";

/// The page's policy for the harness's canonical origin, exactly.
const PAGE_POLICY: &str = "default-src 'none'; script-src https://stratum.test/_stratum/assets/ 'wasm-unsafe-eval'; script-src-attr 'none'; style-src https://stratum.test/_stratum/assets/; style-src-attr 'none'; connect-src 'self'; img-src blob:; object-src 'none'; frame-src 'none'; worker-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'";

const ASSET_POLICY: &str = "default-src 'none'; sandbox; frame-ancestors 'none'";

/// The smallest WebAssembly module there is: the magic and the version.
/// The stand-in dist ships exactly this.
const EMPTY_WASM_MODULE: &[u8] = b"\0asm\x01\0\0\0";

fn dist(name: &str) -> &'static [u8] {
    DIST.iter()
        .find(|(n, _)| *n == name)
        .map(|(_, bytes)| *bytes)
        .expect("a dist file")
}

/// The build identifier, computed here from the committed files by the
/// contract's definition and not taken from the gate.
fn build_id() -> String {
    let mut input = Vec::new();
    for (name, bytes) in DIST {
        input.extend_from_slice(name.as_bytes());
        input.push(0);
        input.extend_from_slice(bytes.len().to_string().as_bytes());
        input.push(b'\n');
        input.extend_from_slice(bytes);
    }
    Sha256Digest::of(&input).to_hex()[..16].to_owned()
}

fn asset_dir() -> String {
    format!("/_stratum/assets/{}", build_id())
}

fn asset_path(name: &str) -> String {
    format!("{}/{name}", asset_dir())
}

/// An unsigned request closing the connection; `extra` is whole field
/// lines, each ending CRLF.
fn req(method: &str, target: &str, extra: &str) -> Vec<u8> {
    format!("{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n{extra}\r\n")
        .into_bytes()
}

fn names(r: &Reply) -> Vec<&str> {
    r.headers.iter().map(|(n, _)| n.as_str()).collect()
}

/// Every value of field `name`.
fn values<'a>(r: &'a Reply, name: &str) -> Vec<&'a str> {
    r.headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
        .collect()
}

fn head_len(raw: &[u8]) -> usize {
    raw.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a head")
        + 4
}

/// The log lines written since line `from`, parsed.
fn log_since(h: &Harness, from: usize) -> Vec<serde_json::Value> {
    h.log
        .text()
        .lines()
        .skip(from)
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

fn log_len(h: &Harness) -> usize {
    h.log.text().lines().count()
}

/// Nothing reached the pod server or the controller's tenant socket.
fn assert_nothing_forwarded(h: &Harness, context: &str) {
    assert_eq!(h.upstream.count(), 0, "{context}: pod server untouched");
    assert!(
        h.controller.tenant_requests().is_empty(),
        "{context}: tenant socket untouched"
    );
}

// ------------------------------------------------------------- html scanner

/// One tag of an HTML document.
#[derive(Debug)]
struct Tag {
    /// Lower-cased.
    name: String,
    /// Names lower-cased; a value is empty when the attribute has none.
    attrs: Vec<(String, String)>,
    /// For a `script` or `style` start tag, the raw text up to its end tag.
    text: String,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// The start tags of `html`, comments and declarations skipped, with the
/// raw text of each `script` and `style` element. Small on purpose: it
/// reads the attribute syntaxes a browser does (quoted either way, bare,
/// valueless) so an attribute cannot hide from the checks below.
fn start_tags(html: &str) -> Vec<Tag> {
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut tags = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if html[i..].starts_with("<!--") {
            i = html[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |end| i + 4 + end + 3);
            continue;
        }
        let mut j = i + 1;
        let name_start = j;
        while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
            j += 1;
        }
        if j == name_start {
            // An end tag, a declaration or a stray `<`.
            i += 1;
            continue;
        }
        let name = lower[name_start..j].to_owned();
        let mut attrs = Vec::new();
        loop {
            while j < bytes.len() && (bytes[j].is_ascii_whitespace() || bytes[j] == b'/') {
                j += 1;
            }
            if j >= bytes.len() || bytes[j] == b'>' {
                break;
            }
            let attr_start = j;
            while j < bytes.len()
                && !bytes[j].is_ascii_whitespace()
                && !matches!(bytes[j], b'=' | b'>' | b'/')
            {
                j += 1;
            }
            let attr = lower[attr_start..j].to_owned();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut value = String::new();
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let quote = bytes[j];
                    let value_start = j + 1;
                    j = value_start;
                    while j < bytes.len() && bytes[j] != quote {
                        j += 1;
                    }
                    html[value_start..j].clone_into(&mut value);
                    j += 1;
                } else {
                    let value_start = j;
                    while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    html[value_start..j].clone_into(&mut value);
                }
            }
            if attr.is_empty() {
                j += 1;
            } else {
                attrs.push((attr, value));
            }
        }
        i = (j + 1).min(bytes.len());
        let mut text = String::new();
        if name == "script" || name == "style" {
            let end = lower[i..]
                .find(&format!("</{name}"))
                .map_or(bytes.len(), |at| i + at);
            html[i..end].clone_into(&mut text);
            i = end;
        }
        tags.push(Tag { name, attrs, text });
    }
    tags
}

/// What in `html` would run or style from the document itself: an inline
/// script, a `style` element, a `style` attribute, an event-handler
/// attribute or a `javascript:` URL. Empty for a clean page.
fn inline_code(html: &str) -> Vec<String> {
    let mut found = Vec::new();
    for tag in start_tags(html) {
        if tag.name == "style" {
            found.push("a style element".to_owned());
        }
        if tag.name == "script" {
            if tag.attr("src").is_none_or(str::is_empty) {
                found.push("a script element without src".to_owned());
            }
            if !tag.text.trim().is_empty() {
                found.push(format!("script text {:?}", tag.text.trim()));
            }
        }
        for (attr, value) in &tag.attrs {
            if attr == "style" {
                found.push(format!("a style attribute on <{}>", tag.name));
            }
            if attr.starts_with("on") {
                found.push(format!("the handler attribute {attr} on <{}>", tag.name));
            }
            let url: String = value
                .chars()
                .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
                .collect::<String>()
                .to_ascii_lowercase();
            if url.starts_with("javascript:") {
                found.push(format!("a javascript: URL in {attr} on <{}>", tag.name));
            }
        }
    }
    found
}

/// Every `src` and `href` in `html`.
fn references(html: &str) -> Vec<String> {
    start_tags(html)
        .iter()
        .flat_map(|tag| ["src", "href"].into_iter().filter_map(|a| tag.attr(a)))
        .map(str::to_owned)
        .collect()
}

/// The check that guards the dist can fail: each kind of inline code is
/// found, however the attribute is written, and a clean page passes.
#[test]
fn ws50_the_inline_code_check_finds_each_kind() {
    let clean = "<!doctype html><html><head><!-- <script>x()</script> --><link rel=stylesheet href=\"/a.css\"><script type=\"module\" src='/b.js'></script></head><body><p class=on>one</p></body></html>";
    assert_eq!(inline_code(clean), Vec::<String>::new(), "a clean page");
    assert_eq!(references(clean), ["/a.css", "/b.js"], "references");
    for bad in [
        "<script>go()</script>",
        "<SCRIPT type=module>go()</SCRIPT>",
        "<script src=\"/b.js\">go()</script>",
        "<script src>go()</script>",
        "<style>p{}</style>",
        "<p style=\"color:red\">x</p>",
        "<p STYLE=color:red>x</p>",
        "<p data-x='>' style='a:b'>x</p>",
        "<body onload=\"go()\">",
        "<img src=x OnError=go()>",
        "<img src=x\nonerror\n=\n'go()'>",
        "<svg/onload=go()>",
        "<a href=\"javascript:go()\">x</a>",
        "<a href=' Java\tScript:go()'>x</a>",
    ] {
        assert!(!inline_code(bad).is_empty(), "{bad:?} is found");
    }
}

// ------------------------------------------------------------------ the dist

/// WS50, WS51: the committed dist is the five files; `index.html` holds the
/// token wherever it names an asset, names nothing else, and holds no
/// inline script, style element, `style` attribute, handler attribute or
/// `javascript:` URL; the module starts with the WebAssembly magic.
#[test]
fn ws50_the_committed_dist_is_clean_and_tokenised() {
    let page = std::str::from_utf8(dist("index.html")).expect("index.html is UTF-8");
    assert!(page.contains(TOKEN), "index.html holds {TOKEN}");
    assert_eq!(
        inline_code(page),
        Vec::<String>::new(),
        "index.html holds no inline code"
    );
    let refs = references(page);
    for name in ["app.css", "boot.js"] {
        assert!(
            refs.contains(&format!("{TOKEN}/{name}")),
            "index.html references {name} through the token: {refs:?}"
        );
    }
    for reference in &refs {
        let name = reference
            .strip_prefix(TOKEN)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or_else(|| {
                panic!("{reference:?} is not under {TOKEN}: the page loads only its own assets")
            });
        assert!(
            ASSETS.iter().any(|(asset, _)| *asset == name),
            "{reference:?} names one of the four assets"
        );
    }
    assert!(
        !page.contains("{{") || page.matches("{{").count() == page.matches(TOKEN).count(),
        "nothing else is templated"
    );
    for (name, bytes) in DIST {
        assert!(!bytes.is_empty(), "{name} is not empty");
    }
    let boot = std::str::from_utf8(dist("boot.js")).expect("boot.js is UTF-8");
    assert!(
        boot.contains("./stratum_web.js"),
        "boot.js imports the glue relative to itself"
    );
    let wasm = dist("stratum_web_bg.wasm");
    assert!(
        wasm.starts_with(b"\0asm"),
        "stratum_web_bg.wasm starts with the WebAssembly magic"
    );
    if wasm == EMPTY_WASM_MODULE {
        eprintln!(
            "note: a STAND-IN dist is embedded (stratum_web_bg.wasm is the empty module); \
             run scripts/build-web.sh for the real application"
        );
    } else {
        eprintln!(
            "note: the embedded dist is a real build: build {}, stratum_web_bg.wasm {} bytes",
            build_id(),
            wasm.len()
        );
    }
}

// ------------------------------------------------------------------ the page

/// WS52, WS53, WS56: `GET /` is the page with every token replaced by this
/// build's asset path, with exactly the page's fields; `HEAD /` is the same
/// head with no body; the log line has the route class `web` and names
/// nobody.
#[tokio::test]
async fn ws52_the_page_is_served_with_exactly_its_fields() {
    let h = Harness::start().await;
    let before = log_len(&h);
    let raw = send_raw(h.addr, &req("GET", "/", "")).await;
    let r = parse_reply(&raw).expect("reply");
    assert_eq!(r.status, 200, "served");
    assert_eq!(
        names(&r),
        [
            "Content-Type",
            "Content-Length",
            "Cache-Control",
            "Content-Security-Policy",
            "X-Content-Type-Options",
            "X-Frame-Options",
            "Referrer-Policy",
            "Cross-Origin-Opener-Policy",
            "Cross-Origin-Resource-Policy",
            "Permissions-Policy",
            "Connection",
        ],
        "exactly these fields"
    );
    for (name, value) in [
        ("content-type", "text/html; charset=utf-8"),
        ("cache-control", "no-store"),
        ("content-security-policy", PAGE_POLICY),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
        ),
        ("connection", "close"),
    ] {
        assert_eq!(r.header(name), Some(value), "{name}");
    }
    let committed = std::str::from_utf8(dist("index.html")).expect("UTF-8");
    let expected = committed.replace(TOKEN, &asset_dir());
    let body = std::str::from_utf8(&r.body).expect("the page is UTF-8");
    assert_eq!(body, expected, "the committed page, token replaced");
    assert!(!body.contains(TOKEN), "no token is left");
    assert!(
        body.contains(&asset_dir()),
        "the page names the build the contract defines: {}",
        build_id()
    );
    assert_eq!(
        r.header("content-length"),
        Some(expected.len().to_string().as_str()),
        "length"
    );
    assert_eq!(raw.len(), head_len(&raw) + expected.len(), "nothing after");

    let head = send_raw(h.addr, &req("HEAD", "/", "")).await;
    assert_eq!(head.len(), head_len(&head), "HEAD: no body");
    assert_eq!(
        head,
        &raw[..head_len(&raw)],
        "HEAD: the head a GET has, byte for byte"
    );

    let lines = log_since(&h, before);
    assert_eq!(lines.len(), 2, "one line per request");
    for (line, method) in lines.iter().zip(["GET", "HEAD"]) {
        assert_eq!(line["route"], "web", "{method}: route class");
        assert_eq!(line["decision"], "web_page", "{method}: decision");
        assert_eq!(line["status"], 200, "{method}: status");
        assert_eq!(line["method"], method, "method");
        assert!(line["requester"].is_null(), "{method}: no requester");
        assert!(line["owner"].is_null(), "{method}: no owner");
    }
    assert_eq!(
        lines[0]["bytes_out"],
        raw.len(),
        "GET: head and body counted"
    );
    assert_eq!(lines[1]["bytes_out"], head.len(), "HEAD: the head counted");
    assert_nothing_forwarded(&h, "the page");
}

/// WS54: the policy allows script and style from the canonical origin's
/// asset path and never from `'self'`, an inline source or any other
/// host, and is the same whatever the request says about where it came
/// from.
#[tokio::test]
async fn ws54_the_policy_names_the_canonical_origin_and_never_self() {
    let h = Harness::start().await;
    let spoofed = [
        String::new(),
        "X-Forwarded-Host: evil.example\r\nForwarded: host=evil.example;proto=http\r\nX-Forwarded-Proto: http\r\n".to_owned(),
        format!("Origin: {ORIGIN}\r\nReferer: https://evil.example/\r\n"),
    ];
    for extra in &spoofed {
        let r = send(h.addr, &req("GET", "/", extra)).await;
        assert_eq!(r.status, 200, "{extra:?}");
        assert_eq!(
            values(&r, "content-security-policy"),
            [PAGE_POLICY],
            "{extra:?}: one policy, from the directory's origin"
        );
    }
    // `Host` is compared without case; the policy still spells the origin
    // as the directory does.
    let raw = "GET / HTTP/1.1\r\nHost: STRATUM.TEST\r\nConnection: close\r\n\r\n";
    let r = send(h.addr, raw.as_bytes()).await;
    assert_eq!(r.status, 200, "host in capitals");
    let policy = r.header("content-security-policy").expect("policy");
    assert_eq!(policy, PAGE_POLICY, "not taken from Host");

    let directives: Vec<(&str, Vec<&str>)> = policy
        .split(';')
        .map(|d| {
            let mut words = d.split_whitespace();
            (words.next().expect("a directive name"), words.collect())
        })
        .collect();
    let sources = |name: &str| -> &[&str] {
        directives
            .iter()
            .find(|(n, _)| *n == name)
            .map_or_else(|| panic!("the policy has {name}"), |(_, v)| v.as_slice())
    };
    let asset_source = format!("{ORIGIN}/_stratum/assets/");
    assert_eq!(
        sources("script-src"),
        [asset_source.as_str(), "'wasm-unsafe-eval'"],
        "script-src"
    );
    assert_eq!(sources("style-src"), [asset_source.as_str()], "style-src");
    for name in ["script-src", "style-src", "default-src"] {
        for forbidden in [
            "'self'",
            "'unsafe-inline'",
            "'unsafe-eval'",
            "*",
            "data:",
            "blob:",
            "https:",
        ] {
            assert!(
                !sources(name).contains(&forbidden),
                "{name} does not allow {forbidden}"
            );
        }
    }
    assert_eq!(sources("default-src"), ["'none'"], "default-src");
    assert_eq!(
        sources("connect-src"),
        ["'self'"],
        "the page calls its own node"
    );
    for name in [
        "script-src-attr",
        "style-src-attr",
        "object-src",
        "frame-src",
        "worker-src",
        "base-uri",
        "form-action",
        "frame-ancestors",
    ] {
        assert_eq!(sources(name), ["'none'"], "{name}");
    }
    // A member's file is on the same origin but outside the asset path, so
    // no source in the policy covers it.
    let pod_url = format!("{ORIGIN}/pods/{}/evil.js", pk(&h.a));
    assert!(
        !pod_url.starts_with(&asset_source),
        "a pod URL is not under the asset path"
    );
}

/// WS55: everything the served page loads is one of this build's assets,
/// and each is there.
#[tokio::test]
async fn ws55_everything_the_page_loads_is_an_asset_of_this_build() {
    let h = Harness::start().await;
    let r = send(h.addr, &req("GET", "/", "")).await;
    let page = std::str::from_utf8(&r.body).expect("UTF-8");
    assert_eq!(inline_code(page), Vec::<String>::new(), "as served");
    let refs = references(page);
    assert!(!refs.is_empty(), "the page loads something");
    for reference in refs {
        let name = reference
            .strip_prefix(&format!("{}/", asset_dir()))
            .unwrap_or_else(|| panic!("{reference:?} is under this build's asset path"));
        assert!(
            ASSETS.iter().any(|(asset, _)| *asset == name),
            "{reference:?} names an asset"
        );
        let asset = send(h.addr, &req("GET", &reference, "")).await;
        assert_eq!(asset.status, 200, "{reference} is served");
    }
}

// ---------------------------------------------------------------- the assets

/// WS59: a matching `If-None-Match` on `target` is 304 with the 304 fields
/// and no body; one that does not match is the whole asset again.
async fn assert_conditional(h: &Harness, name: &str, target: &str, etag: &str, bytes: &[u8]) {
    let weak = format!("W/{etag}");
    let listed = format!("\"0\", {etag}");
    for (method, condition) in [
        ("GET", etag),
        ("HEAD", etag),
        ("GET", weak.as_str()),
        ("GET", listed.as_str()),
        ("GET", "*"),
    ] {
        let raw = send_raw(
            h.addr,
            &req(method, target, &format!("If-None-Match: {condition}\r\n")),
        )
        .await;
        let r = parse_reply(&raw).expect("reply");
        assert_eq!(r.status, 304, "{name}: {method} If-None-Match {condition}");
        assert_eq!(raw.len(), head_len(&raw), "{name}: 304 has no body");
        assert_eq!(
            names(&r),
            [
                "ETag",
                "Cache-Control",
                "X-Content-Type-Options",
                "Cross-Origin-Resource-Policy",
                "Referrer-Policy",
                "Content-Security-Policy",
                "Connection",
            ],
            "{name}: 304 fields"
        );
        assert_eq!(r.header("etag"), Some(etag), "{name}: 304 etag");
    }
    for stale in ["\"0\"", etag.trim_matches('"')] {
        let r = send(
            h.addr,
            &req("GET", target, &format!("If-None-Match: {stale}\r\n")),
        )
        .await;
        assert_eq!(r.status, 200, "{name}: If-None-Match {stale} is no match");
        assert_eq!(r.body, bytes, "{name}: the whole asset again");
    }
}

/// WS57, WS58, WS59: each asset is served under this build's identifier
/// with its exact type, its own SHA-256 as a strong entity tag, a year of
/// immutable caching and exactly the asset fields; `HEAD` has no body; a
/// matching `If-None-Match` is 304 with no body.
#[tokio::test]
async fn ws57_assets_are_served_with_exactly_their_fields() {
    let h = Harness::start().await;
    for (name, content_type) in ASSETS {
        let bytes = dist(name);
        let etag = format!("\"{}\"", Sha256Digest::of(bytes).to_hex());
        let target = asset_path(name);
        let before = log_len(&h);

        let raw = send_raw(h.addr, &req("GET", &target, "")).await;
        let r = parse_reply(&raw).expect("reply");
        assert_eq!(r.status, 200, "{name}: served");
        assert_eq!(
            names(&r),
            [
                "Content-Type",
                "Content-Length",
                "ETag",
                "Cache-Control",
                "X-Content-Type-Options",
                "Cross-Origin-Resource-Policy",
                "Referrer-Policy",
                "Content-Security-Policy",
                "Connection",
            ],
            "{name}: exactly these fields"
        );
        for (field, value) in [
            ("content-type", content_type),
            ("content-length", bytes.len().to_string().as_str()),
            ("etag", etag.as_str()),
            ("cache-control", "public, max-age=31536000, immutable"),
            ("x-content-type-options", "nosniff"),
            ("cross-origin-resource-policy", "same-origin"),
            ("referrer-policy", "no-referrer"),
            ("content-security-policy", ASSET_POLICY),
        ] {
            assert_eq!(r.header(field), Some(value), "{name}: {field}");
        }
        assert_eq!(r.header("content-encoding"), None, "{name}: uncompressed");
        assert_eq!(
            &raw[head_len(&raw)..],
            bytes,
            "{name}: the committed bytes, nothing more"
        );

        let head = send_raw(h.addr, &req("HEAD", &target, "")).await;
        assert_eq!(
            head,
            &raw[..head_len(&raw)],
            "{name}: HEAD is the GET head and no body"
        );

        assert_conditional(&h, name, &target, &etag, bytes).await;

        let lines = log_since(&h, before);
        let decisions: Vec<&str> = lines
            .iter()
            .map(|l| l["decision"].as_str().expect("decision"))
            .collect();
        assert_eq!(
            decisions,
            [
                "web_asset",
                "web_asset",
                "web_not_modified",
                "web_not_modified",
                "web_not_modified",
                "web_not_modified",
                "web_not_modified",
                "web_asset",
                "web_asset",
            ],
            "{name}: decisions"
        );
        for line in &lines {
            assert_eq!(line["route"], "web", "{name}: route class");
            assert!(line["requester"].is_null(), "{name}: no requester");
        }
    }
    assert_nothing_forwarded(&h, "assets");
}

/// WS60: a connection is kept for the next request unless the caller asks
/// to close it, so a browser loads the page and its assets on one.
#[tokio::test]
async fn ws60_one_connection_serves_the_page_and_its_assets() {
    let h = Harness::start().await;
    let css = dist("app.css");
    let mut stream = TcpStream::connect(h.addr).await.expect("connect");
    let first = format!("GET / HTTP/1.1\r\nHost: {HOST}\r\n\r\n");
    let second = format!(
        "HEAD {} HTTP/1.1\r\nHost: {HOST}\r\n\r\n",
        asset_path("boot.js")
    );
    let third = format!(
        "GET {} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\n\r\n",
        asset_path("app.css")
    );
    for request in [first, second, third] {
        stream.write_all(request.as_bytes()).await.expect("write");
    }
    let mut raw = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        stream.read_to_end(&mut raw),
    )
    .await
    .expect("closed after the third")
    .expect("read");
    let text = String::from_utf8_lossy(&raw);
    assert_eq!(text.matches("HTTP/1.1 200 OK\r\n").count(), 3, "three");
    assert_eq!(
        text.matches("Connection: close\r\n").count(),
        1,
        "only the last closes"
    );
    assert!(raw.ends_with(css), "the last body is the stylesheet");
}

// ------------------------------------------------------------------ refusals

/// WS61: there is no fallback. A wrong build identifier, an unknown name, a
/// query, or any spelling of a path other than the exact one is 404
/// `not_found`; so is `/index.html` and every other path at or under
/// `/_stratum`. None reaches an upstream, signed by a member or not.
#[tokio::test]
async fn ws61_anything_but_the_exact_targets_is_404_and_never_forwarded() {
    let h = Harness::start().await;
    let id = build_id();
    let targets = [
        "/?".to_owned(),
        "/?x".to_owned(),
        "/?x=1".to_owned(),
        "/index.html".to_owned(),
        "/index".to_owned(),
        "//".to_owned(),
        "/app.css".to_owned(),
        "/boot.js".to_owned(),
        "/favicon.ico".to_owned(),
        "/pod".to_owned(),
        "/join/abc".to_owned(),
        "/_stratum".to_owned(),
        "/_stratum/".to_owned(),
        "/_stratum/assets".to_owned(),
        "/_stratum/assets/".to_owned(),
        "/_stratum/health".to_owned(),
        "/_stratum/../pods/x".to_owned(),
        format!("/_stratum/pods/{}/x", pk(&h.a)),
        "/_stratum/api/v1/catalogue".to_owned(),
        format!("/_stratum/assets/{id}"),
        format!("/_stratum/assets/{id}/"),
        format!("/_stratum/assets/{id}/index.html"),
        format!("/_stratum/assets/{id}/nothing.js"),
        format!("/_stratum/assets/{id}/app.css.map"),
        format!("/_stratum/assets/{id}/app.css/"),
        format!("/_stratum/assets/{id}/app.css?v=1"),
        format!("/_stratum/assets/{id}/APP.CSS"),
        format!("/_stratum/assets/{id}/../x"),
        format!("/_stratum/assets/{id}/../{id}/app.css"),
        format!("/_stratum/assets/{id}/./app.css"),
        format!("/_stratum/assets/{id}//app.css"),
        format!("/_stratum/assets//{id}/app.css"),
        format!("/_stratum//assets/{id}/app.css"),
        format!("//_stratum/assets/{id}/app.css"),
        format!("/_stratum/assets/{id}%2fapp.css"),
        format!("/_stratum/assets/{id}%2Fapp.css"),
        format!("/_stratum/assets/{id}/app%2ecss"),
        format!("/_stratum%2fassets/{id}/app.css"),
        format!("/_stratum/assets/{id}/..%2fapp.css"),
        format!("/_stratum/assets/{id}\\app.css"),
        format!("/_stratum/assets/{}/app.css", id.to_uppercase()),
        format!("/_stratum/assets/{}/app.css", "0".repeat(16)),
        format!("/_stratum/assets/{}/app.css", &id[..15]),
        format!("/_stratum/assets/{id}0/app.css"),
        "/_stratum/assets/latest/app.css".to_owned(),
    ];
    for target in &targets {
        for method in ["GET", "HEAD", "POST"] {
            let raw = send_raw(h.addr, &req(method, target, "")).await;
            let r = parse_reply(&raw).expect("reply");
            assert_eq!(r.status, 404, "{method} {target}");
            if method != "HEAD" {
                assert_eq!(r.error_code(), "not_found", "{method} {target}: code");
            }
        }
        // A member's signature changes nothing.
        let auth = sign(&h.a, "GET", target, None, h.now());
        let r = send(h.addr, &get_req(target, Some(&auth))).await;
        assert_eq!(r.status, 404, "signed GET {target}");
    }
    assert_nothing_forwarded(&h, "404s");

    // The log gives `/` and the reserved prefix the class `web`.
    let before = log_len(&h);
    for target in ["/?x", "/_stratum/health", "/index.html"] {
        send(h.addr, &req("GET", target, "")).await;
    }
    let routes: Vec<String> = log_since(&h, before)
        .iter()
        .map(|l| l["route"].as_str().expect("route").to_owned())
        .collect();
    assert_eq!(routes, ["web", "web", "other"], "route classes");
}

/// WS61: a query the grammar refuses is 400 before the route is looked at,
/// as on every route.
#[tokio::test]
async fn ws61_a_query_outside_the_grammar_is_400() {
    let h = Harness::start().await;
    let r = send(h.addr, &req("GET", "/?a=<b>", "")).await;
    assert_eq!(r.status, 400, "grammar first");
    assert_eq!(r.error_code(), "bad_request", "code");
}

/// WS62: only `GET` and `HEAD`. Any other method on the page or an asset is
/// 405 with `Allow: GET, HEAD`, and nothing is forwarded.
#[tokio::test]
async fn ws62_other_methods_are_405_with_allow() {
    let h = Harness::start().await;
    for target in ["/".to_owned(), asset_path("boot.js")] {
        for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "get"] {
            let raw = format!(
                "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let r = send(h.addr, raw.as_bytes()).await;
            assert_eq!(r.status, 405, "{method} {target}");
            assert_eq!(r.error_code(), "method_not_allowed", "{method} {target}");
            assert_eq!(
                r.header("allow"),
                Some("GET, HEAD"),
                "{method} {target}: allow"
            );
            assert!(
                r.header("access-control-allow-origin").is_none(),
                "{method} {target}: no CORS"
            );
        }
    }
    // A signed POST with a body is refused the same way; the body is not
    // read and goes nowhere.
    let body = b"{\"x\":1}";
    let auth = sign(&h.a, "POST", "/", Some(body), h.now());
    let mut raw = format!(
        "POST / HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    let r = send(h.addr, &raw).await;
    assert_eq!(r.status, 405, "signed POST /");
    assert_nothing_forwarded(&h, "405s");
}

/// WS63: the `Host` and `Origin` rules of every route: another `Host` is
/// 421 and another `Origin` 403, on the page and on an asset, and the
/// canonical `Origin` is accepted.
#[tokio::test]
async fn ws63_host_and_origin_are_held_to_the_canonical_name() {
    let h = Harness::start().await;
    for target in ["/".to_owned(), asset_path("app.css")] {
        for host in ["127.0.0.1:7461", "evil.example", "stratum.test:8443", ""] {
            let raw = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            let r = send(h.addr, raw.as_bytes()).await;
            assert_eq!(r.status, 421, "{target} with Host {host:?}");
            assert_eq!(r.error_code(), "misdirected_request", "code");
            assert!(
                r.header("content-security-policy").is_none(),
                "{target} with Host {host:?}: no page"
            );
        }
        for origin in [
            "https://evil.example",
            "http://stratum.test",
            "null",
            "https://stratum.test.evil.example",
        ] {
            let r = send(
                h.addr,
                &req("GET", &target, &format!("Origin: {origin}\r\n")),
            )
            .await;
            assert_eq!(r.status, 403, "{target} with Origin {origin}");
            assert_eq!(r.error_code(), "forbidden", "code");
        }
        let r = send(
            h.addr,
            &req("GET", &target, &format!("Origin: {ORIGIN}\r\n")),
        )
        .await;
        assert_eq!(r.status, 200, "{target} with the canonical Origin");
        assert!(
            r.header("access-control-allow-origin").is_none(),
            "{target}: no CORS field"
        );
    }
}

/// WS64: with no member directory the canonical origin is unknown, so the
/// page and the assets are 503 `gate_unavailable`; a target that names
/// nothing is still 404.
#[tokio::test]
async fn ws64_without_a_directory_the_page_is_503() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let upstream = Upstream::start().await;
    let clock = stratum_gate::ManualClock::new(T0);
    let log = LogCapture::default();
    let gate = stratum_gate::start(options(&upstream, tmp.path(), &clock, &log))
        .await
        .expect("start");
    for target in ["/".to_owned(), asset_path("app.css")] {
        for method in ["GET", "HEAD", "POST"] {
            let r = send(gate.local_addr(), &req(method, &target, "")).await;
            assert_eq!(r.status, 503, "{method} {target}");
            if method != "HEAD" {
                assert_eq!(r.error_code(), "gate_unavailable", "{method} {target}");
            }
            assert!(
                r.header("content-security-policy").is_none(),
                "{method} {target}: no page without an origin to name"
            );
        }
    }
    let r = send(gate.local_addr(), &req("GET", "/_stratum/x", "")).await;
    assert_eq!(r.status, 404, "the allow-list comes first");
    assert_eq!(upstream.count(), 0, "nothing forwarded");
    gate.shutdown().await;
}

/// WS65: the page outlives the directory's lease. With the controller away
/// and the lease run out, pod requests are 503 and the page and its assets
/// are still served, with the origin of the directory last held.
#[tokio::test]
async fn ws65_the_page_is_served_after_the_lease_has_run_out() {
    let h = Harness::start().await;
    h.controller.stop().await;
    h.clock.advance(301);
    let own = format!("/pods/{}/x", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&h.a, &own)).await;
    assert_eq!(r.status, 503, "the lease is over for a pod");
    let r = send(h.addr, &req("GET", "/", "")).await;
    assert_eq!(r.status, 200, "the page");
    assert_eq!(
        r.header("content-security-policy"),
        Some(PAGE_POLICY),
        "the origin last held"
    );
    let r = send(h.addr, &req("GET", &asset_path("boot.js"), "")).await;
    assert_eq!(r.status, 200, "an asset");
    assert_nothing_forwarded(&h, "after the lease");
}

/// WS66: the proxy listener serves no page. It is for application keys;
/// the page and the assets are 403 `app_forbidden` there, as admission and
/// tenant routes are, and a target that names nothing is still 404.
#[tokio::test]
async fn ws66_the_proxy_listener_serves_no_page() {
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |_| {},
    )
    .await;
    let proxy: SocketAddr = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    let before = log_len(&h);
    for target in ["/".to_owned(), asset_path("stratum_web_bg.wasm")] {
        for method in ["GET", "HEAD", "POST"] {
            let r = send(proxy, &req(method, &target, "")).await;
            assert_eq!(r.status, 403, "{method} {target} on the proxy listener");
            if method != "HEAD" {
                assert_eq!(r.error_code(), "app_forbidden", "{method} {target}");
            }
            assert!(
                r.header("content-security-policy").is_none(),
                "{method} {target}: no page"
            );
        }
    }
    for line in log_since(&h, before) {
        assert_eq!(line["route"], "web", "route class");
        assert_eq!(line["decision"], "proxy_web_forbidden", "decision");
    }
    let r = send(proxy, &req("GET", "/_stratum/x", "")).await;
    assert_eq!(r.status, 404, "nothing to name");
    // The member listener of the same gate serves it.
    let r = send(h.addr, &req("GET", "/", "")).await;
    assert_eq!(r.status, 200, "member listener");
    assert_nothing_forwarded(&h, "proxy listener");
}

/// WS67: the page and the assets take no token from any rate bucket, and
/// requests for them leave the signed limits as they were: with a pod
/// bucket of one token, a hundred page loads later the one signed request
/// is still forwarded.
#[tokio::test]
async fn ws67_the_page_spends_no_rate_tokens() {
    let one = stratum_gate::PodRateLimits {
        per_principal_rate: 1,
        per_principal_burst: 1,
        app_keys_rate: 1,
        app_keys_burst: 1,
        node_rate: 1,
        node_burst: 1,
    };
    let h = Harness::start_with(|o| o.with_pod_rate_limits(Some(one)), |_| {}).await;
    for i in 0..50 {
        let r = send(h.addr, &req("GET", "/", "")).await;
        assert_eq!(r.status, 200, "page load {i}");
        let r = send(h.addr, &req("GET", &asset_path("app.css"), "")).await;
        assert_eq!(r.status, 200, "asset load {i}");
    }
    let own = format!("/pods/{}/x", pk(&h.a));
    let r = send(h.addr, &h.signed_get(&h.a, &own)).await;
    assert_eq!(r.status, 201, "the one token is still there");
    let r = send(h.addr, &h.signed_get(&h.a, &own)).await;
    assert_eq!(r.status, 429, "and it was the only one");
}

// ------------------------------------------- members' files on the same origin

/// WS68: a browser cannot load a member's file as a script, a stylesheet, a
/// frame, an image, a worker or a document. Such a load carries no
/// `Authorization`, and an unsigned `GET` or `HEAD` of any pod path other
/// than the profile card is 401 whatever `Sec-Fetch-Dest` and the other
/// fetch metadata say; nothing is forwarded.
#[tokio::test]
async fn ws68_unsigned_pod_reads_are_401_whatever_the_fetch_metadata() {
    let h = Harness::start().await;
    let a = pk(&h.a);
    let paths = [
        format!("/pods/{a}/evil.js"),
        format!("/pods/{a}/evil.html"),
        format!("/pods/{a}/sw.js"),
        format!("/pods/{a}/"),
        format!("/pods/{a}/public/"),
        format!("/pods/{a}/profile/"),
        format!("/pods/{a}/profile/card"),
        format!("/pods/{a}/profile/card.acl"),
        format!("/pods/{a}/profile/card.jsonld.acl"),
        format!("/pods/{a}/profile/card.jsonld/"),
        format!("/pods/{a}/profile/card.jsonld?x=1"),
        format!("/pods/{a}/profile/card.js"),
        format!("/pods/{a}/profile/cards"),
        format!("/pods/{a}.acl"),
    ];
    let dests = [
        "script",
        "style",
        "document",
        "iframe",
        "frame",
        "image",
        "worker",
        "sharedworker",
        "serviceworker",
        "font",
        "manifest",
        "object",
        "embed",
        "empty",
        "",
    ];
    for path in &paths {
        for dest in dests {
            for method in ["GET", "HEAD"] {
                let extra = format!(
                    "Sec-Fetch-Dest: {dest}\r\nSec-Fetch-Mode: no-cors\r\nSec-Fetch-Site: same-origin\r\nSec-Fetch-User: ?1\r\nService-Worker: script\r\nAccept: */*\r\nReferer: {ORIGIN}/\r\nCookie: session=1\r\n"
                );
                let r = send(h.addr, &req(method, path, &extra)).await;
                assert_eq!(r.status, 401, "{method} {path} as {dest:?}");
                assert_eq!(
                    r.header("www-authenticate"),
                    Some("Nostr"),
                    "{method} {path} as {dest:?}: challenge"
                );
            }
        }
    }
    assert_nothing_forwarded(&h, "unsigned pod reads");
}

/// WS69: every answer relayed from a pod carries, once each and whatever
/// the pod server sent under those names, `Content-Security-Policy:
/// sandbox`, `X-Content-Type-Options: nosniff` and `Cache-Control:
/// no-store`; and never `Service-Worker-Allowed`, a report-only policy or
/// an `Access-Control-` field. The other fields are in the two tests after
/// this one.
#[tokio::test]
async fn ws69_pod_answers_are_confined_whatever_the_pod_server_sends() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/evil.html", pk(&h.a));
    let hostile = "Content-Type: text/html\r\nContent-Security-Policy: default-src *; script-src 'unsafe-inline'\r\ncontent-security-policy: frame-ancestors *\r\nContent-Security-Policy-Report-Only: default-src 'none'\r\nX-Content-Type-Options: sniff\r\nCache-Control: public, max-age=31536000\r\ncache-control: immutable\r\nService-Worker-Allowed: /\r\nservice-worker-allowed: /\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\nETag: \"e\"\r\n";
    let upstream_answers = [
        (
            "hostile 200",
            200,
            format!("HTTP/1.1 200 OK\r\n{hostile}Content-Length: 25\r\n\r\n<script>alert(1)</script>"),
        ),
        (
            "bare 200",
            200,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nhi".to_owned(),
        ),
        (
            "hostile 404",
            404,
            format!("HTTP/1.1 404 Not Found\r\n{hostile}Content-Length: 0\r\n\r\n"),
        ),
        (
            "hostile 304",
            304,
            format!("HTTP/1.1 304 Not Modified\r\n{hostile}\r\n"),
        ),
        (
            "chunked 200",
            200,
            format!("HTTP/1.1 200 OK\r\n{hostile}Transfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n"),
        ),
    ];
    for (name, status, answer) in upstream_answers {
        h.upstream.set(Behaviour::Respond(answer.into_bytes()));
        for method in ["GET", "HEAD"] {
            // A nonce, so that each request is its own event.
            let auth = sign_nonce(&h.a, method, &target, None, h.now());
            let raw = format!(
                "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n"
            );
            let r = send(h.addr, raw.as_bytes()).await;
            let context = format!("{name}, {method}");
            assert_eq!(r.status, status, "{context}: the pod server's status");
            assert_eq!(
                values(&r, "content-security-policy"),
                ["sandbox"],
                "{context}: one policy, the gate's"
            );
            assert_eq!(
                values(&r, "x-content-type-options"),
                ["nosniff"],
                "{context}: nosniff"
            );
            assert_eq!(
                values(&r, "cache-control"),
                ["no-store"],
                "{context}: no-store"
            );
            for gone in [
                "service-worker-allowed",
                "content-security-policy-report-only",
                "access-control-allow-origin",
                "access-control-allow-credentials",
            ] {
                assert!(values(&r, gone).is_empty(), "{context}: {gone} removed");
            }
        }
    }
    assert_eq!(h.upstream.count(), 10, "each was forwarded");

    // A write's answer is confined too.
    h.upstream.set(Behaviour::Respond(
        format!("HTTP/1.1 201 Created\r\n{hostile}Content-Length: 0\r\n\r\n").into_bytes(),
    ));
    let body = b"<p>hi</p>";
    let auth = sign_nonce(&h.a, "PUT", &target, Some(body), h.now());
    let r = send(h.addr, &crate::common::put_req(&target, &auth, body)).await;
    assert_eq!(r.status, 201, "written");
    assert_eq!(values(&r, "content-security-policy"), ["sandbox"], "PUT");
    assert_eq!(values(&r, "cache-control"), ["no-store"], "PUT");
    assert!(values(&r, "service-worker-allowed").is_empty(), "PUT");
}

/// The fields of a pod server's answer the gate relays, as the contract
/// lists them, in lower case. Written out here, not read from the gate, so
/// that widening the gate's list fails this target.
const RELAYED_FROM_A_POD: [&str; 19] = [
    "accept-patch",
    "accept-post",
    "accept-put",
    "accept-ranges",
    "allow",
    "content-encoding",
    "content-range",
    "content-type",
    "date",
    "etag",
    "last-modified",
    "link",
    "location",
    "ms-author-via",
    "retry-after",
    "updates-via",
    "vary",
    "wac-allow",
    "www-authenticate",
];

/// Fields a pod server must never get to a browser on the node's origin,
/// each with a value a browser would act on.
const NEVER_FROM_A_POD: [(&str, &str); 30] = [
    ("Clear-Site-Data", "\"*\""),
    ("NEL", "{\"report_to\":\"x\",\"max_age\":31536000}"),
    (
        "Report-To",
        "{\"group\":\"x\",\"max_age\":31536000,\"endpoints\":[{\"url\":\"https://evil.example/r\"}]}",
    ),
    ("Reporting-Endpoints", "x=\"https://evil.example/r\""),
    (
        "Strict-Transport-Security",
        "max-age=0; includeSubDomains",
    ),
    ("Alt-Svc", "h3=\"evil.example:443\"; ma=2592000"),
    ("Accept-CH", "Sec-CH-UA-Full-Version-List, Device-Memory"),
    ("Critical-CH", "Device-Memory"),
    ("Set-Cookie", "s=1; Path=/"),
    ("Set-Cookie2", "s=1"),
    ("Refresh", "0; url=https://evil.example/"),
    ("Service-Worker-Allowed", "/"),
    ("Content-Security-Policy-Report-Only", "default-src 'none'"),
    ("Access-Control-Allow-Origin", "*"),
    ("Access-Control-Allow-Credentials", "true"),
    ("Access-Control-Expose-Headers", "*"),
    ("Cross-Origin-Opener-Policy", "unsafe-none"),
    ("Cross-Origin-Embedder-Policy", "unsafe-none"),
    ("Cross-Origin-Resource-Policy", "cross-origin"),
    ("Origin-Agent-Cluster", "?0"),
    ("Permissions-Policy", "camera=*"),
    ("Document-Policy", "force-load-at-top"),
    ("Timing-Allow-Origin", "*"),
    ("SourceMap", "https://evil.example/x.map"),
    ("Expires", "Thu, 31 Dec 2099 00:00:00 GMT"),
    ("Pragma", "cache"),
    ("Server", "evil/1"),
    ("X-Frame-Options", "ALLOWALL"),
    ("X-Cost", "1"),
    ("X-Unknown-To-The-Gate", "1"),
];

/// The fields the gate writes itself on an answer relayed from a pod.
const GATES_OWN: [&str; 6] = [
    "x-content-type-options",
    "content-security-policy",
    "cache-control",
    "content-length",
    "transfer-encoding",
    "connection",
];

/// The fields in `fields` as lines of a head, in order.
fn field_lines(fields: &[(&str, &str)]) -> String {
    let mut lines = String::new();
    for (name, value) in fields {
        lines.push_str(name);
        lines.push_str(": ");
        lines.push_str(value);
        lines.push_str("\r\n");
    }
    lines
}

/// Fails unless `r` holds none of [`NEVER_FROM_A_POD`], nothing but listed
/// fields and the gate's own, and the three confining fields once each.
fn assert_pod_answer_confined(r: &Reply, context: &str) {
    for (name, _) in NEVER_FROM_A_POD {
        assert!(values(r, name).is_empty(), "{context}: {name} removed");
    }
    for name in names(r) {
        let lower = name.to_ascii_lowercase();
        assert!(
            RELAYED_FROM_A_POD.contains(&lower.as_str()) || GATES_OWN.contains(&lower.as_str()),
            "{context}: {name} is neither listed nor the gate's own"
        );
    }
    assert_eq!(
        values(r, "content-security-policy"),
        ["sandbox"],
        "{context}: sandboxed"
    );
    assert_eq!(
        values(r, "x-content-type-options"),
        ["nosniff"],
        "{context}: nosniff"
    );
    assert_eq!(
        values(r, "cache-control"),
        ["no-store"],
        "{context}: no-store"
    );
}

/// WS69: of what a pod server sends, only the listed fields reach the
/// caller. Each field that acts on the origin is sent by a stand-in pod
/// server, alone and in lower case too, and all together, on a read, a
/// refusal, a 304 and a write; none arrives, and every field that does
/// arrive is a listed one or the gate's own.
#[tokio::test]
async fn ws69_only_listed_fields_of_a_pod_answer_reach_the_caller() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/a.txt", pk(&h.a));
    // One at a time, as written and in lower case. The clock moves a second
    // before each request, so that the member's rate limit refills.
    let mut sent = 0;
    for (name, value) in NEVER_FROM_A_POD {
        for spelled in [name.to_owned(), name.to_ascii_lowercase()] {
            h.upstream.set(Behaviour::Respond(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n{spelled}: {value}\r\nContent-Length: 2\r\n\r\nhi"
                )
                .into_bytes(),
            ));
            h.clock.advance(1);
            let auth = sign_nonce(&h.a, "GET", &target, None, h.now());
            let r = send(h.addr, &get_req(&target, Some(&auth))).await;
            sent += 1;
            assert_eq!(r.status, 200, "{spelled}: relayed");
            assert_eq!(r.body, b"hi", "{spelled}: the body");
            assert_pod_answer_confined(&r, &spelled);
        }
    }

    // All together, twice each, on every kind of answer.
    let lower: Vec<(String, &str)> = NEVER_FROM_A_POD
        .iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), *value))
        .collect();
    let lower: Vec<(&str, &str)> = lower.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let mut hostile = field_lines(&NEVER_FROM_A_POD);
    hostile.push_str(&field_lines(&lower));
    let answers = [
        (
            "200",
            200,
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{hostile}Content-Length: 2\r\n\r\nhi"),
        ),
        (
            "chunked 200",
            200,
            format!("HTTP/1.1 200 OK\r\n{hostile}Transfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n0\r\n\r\n"),
        ),
        (
            "403",
            403,
            format!("HTTP/1.1 403 Forbidden\r\n{hostile}Content-Length: 0\r\n\r\n"),
        ),
        (
            "304",
            304,
            format!("HTTP/1.1 304 Not Modified\r\n{hostile}\r\n"),
        ),
    ];
    for (name, status, answer) in answers {
        h.upstream.set(Behaviour::Respond(answer.into_bytes()));
        for method in ["GET", "HEAD"] {
            h.clock.advance(1);
            let auth = sign_nonce(&h.a, method, &target, None, h.now());
            let raw = format!(
                "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n"
            );
            let r = send(h.addr, raw.as_bytes()).await;
            sent += 1;
            assert_eq!(
                r.status, status,
                "{name}, {method}: the pod server's status"
            );
            assert_pod_answer_confined(&r, &format!("{name}, {method}"));
        }
    }
    h.upstream.set(Behaviour::Respond(
        format!("HTTP/1.1 201 Created\r\n{hostile}Content-Length: 0\r\n\r\n").into_bytes(),
    ));
    let body = b"hi";
    h.clock.advance(1);
    let auth = sign_nonce(&h.a, "PUT", &target, Some(body), h.now());
    let r = send(h.addr, &crate::common::put_req(&target, &auth, body)).await;
    sent += 1;
    assert_eq!(r.status, 201, "written");
    assert_pod_answer_confined(&r, "PUT");
    assert_eq!(h.upstream.count(), sent, "each was forwarded");
}

/// WS69: every listed field a pod server sends reaches the caller with its
/// value, repeated fields in the order sent, and a `HEAD` answer still
/// states the length a `GET` has.
#[tokio::test]
async fn ws69_listed_fields_of_a_pod_answer_are_relayed_unchanged() {
    let h = Harness::start().await;
    let target = format!("/pods/{}/a.txt", pk(&h.a));
    let sent: [(&str, &str); 20] = [
        ("Content-Type", "text/plain"),
        ("Content-Encoding", "identity"),
        ("Content-Range", "bytes 0-1/2"),
        ("Accept-Ranges", "bytes"),
        ("ETag", "\"e\""),
        ("Last-Modified", "Thu, 03 Dec 2026 10:00:00 GMT"),
        ("Location", "/pods/x/a.txt"),
        ("Link", "<a.txt.acl>; rel=\"acl\""),
        ("link", "<http://www.w3.org/ns/ldp#Resource>; rel=\"type\""),
        ("WAC-Allow", "user=\"read write\", public=\"\""),
        ("Allow", "GET, HEAD, PUT, DELETE"),
        ("Accept-Patch", "text/n3"),
        ("Accept-Post", "*/*"),
        ("Accept-Put", "*/*"),
        ("WWW-Authenticate", "Nostr realm=\"Solid\""),
        ("Retry-After", "7"),
        ("Date", "Tue, 08 Dec 2026 12:00:00 GMT"),
        ("Vary", "Accept, Authorization"),
        ("MS-Author-Via", "SPARQL"),
        ("Updates-Via", "wss://stratum.test/.notifications"),
    ];
    let fields = field_lines(&sent);
    h.upstream.set(Behaviour::Respond(
        format!("HTTP/1.1 206 Partial Content\r\n{fields}Content-Length: 2\r\n\r\nhi").into_bytes(),
    ));
    for method in ["GET", "HEAD"] {
        let auth = sign_nonce(&h.a, method, &target, None, h.now());
        let raw = format!(
            "{method} {target} HTTP/1.1\r\nHost: {HOST}\r\nAuthorization: {auth}\r\nConnection: close\r\n\r\n"
        );
        let r = send(h.addr, raw.as_bytes()).await;
        assert_eq!(r.status, 206, "{method}");
        let relayed: Vec<(&str, &str)> = r
            .headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .filter(|(n, _)| !GATES_OWN.contains(&n.to_ascii_lowercase().as_str()))
            .collect();
        assert_eq!(relayed, sent, "{method}: as sent, in order");
        assert_eq!(values(&r, "content-length"), ["2"], "{method}: the length");
    }
    let listed: Vec<String> = sent
        .iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    for name in RELAYED_FROM_A_POD {
        assert!(listed.iter().any(|n| n == name), "{name} was exercised");
    }
}

/// WS69 on the proxy listener: an application key's answer is confined the
/// same way.
#[tokio::test]
async fn ws69_pod_answers_on_the_proxy_listener_are_confined() {
    let app = key(9);
    let app_pk = pk(&app);
    let h = Harness::start_with(
        |o| o.with_proxy_listen("127.0.0.1:0".parse().expect("addr")),
        |dir| dir.app_keys.push((app_pk.clone(), pk(&key(1)))),
    )
    .await;
    let proxy = h
        .gate
        .as_ref()
        .expect("gate")
        .proxy_addr()
        .expect("proxy listener");
    h.upstream.set(Behaviour::Respond(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nETag: \"e\"\r\nService-Worker-Allowed: /\r\nClear-Site-Data: \"*\"\r\nStrict-Transport-Security: max-age=0\r\nSet-Cookie: s=1\r\nX-Unknown-To-The-Gate: 1\r\nCache-Control: public\r\nContent-Length: 2\r\n\r\nhi"
            .to_vec(),
    ));
    let target = format!("/pods/{}/x", pk(&h.a));
    let auth = sign_nonce(&app, "GET", &target, None, h.now());
    let r = send(proxy, &get_req(&target, Some(&auth))).await;
    assert_eq!(r.status, 200, "an application key on its owner's pod");
    assert_eq!(values(&r, "content-security-policy"), ["sandbox"], "csp");
    assert_eq!(values(&r, "x-content-type-options"), ["nosniff"], "nosniff");
    assert_eq!(values(&r, "cache-control"), ["no-store"], "no-store");
    assert!(values(&r, "service-worker-allowed").is_empty(), "removed");
    let mut got: Vec<String> = names(&r).iter().map(|n| n.to_ascii_lowercase()).collect();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "cache-control",
            "connection",
            "content-length",
            "content-security-policy",
            "content-type",
            "etag",
            "x-content-type-options",
        ],
        "only listed fields and the gate's own"
    );
}
