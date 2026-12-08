//! The node's front page: one single-page application, embedded in the
//! binary and served from memory at `/` and under
//! `/_stratum/assets/<build-id>/`.
//!
//! The five files of `web-dist/` are compiled in with `include_bytes!`, so
//! a server build needs no WebAssembly toolchain and the gate reads no file
//! to serve them. At start the gate computes one build identifier over the
//! five files and, for each asset, the entity tag it is served with. The
//! page is the one file that is templated: every `{{assets}}` in
//! `index.html` becomes `/_stratum/assets/<build-id>`.
//!
//! Nothing here reaches an upstream. Every path under `/_stratum`, served
//! or not, is answered by the gate itself.
//!
//! The page shares its origin with members' pods, so its
//! `Content-Security-Policy` allows script and style from the asset path
//! alone, never `'self'`: a member's file can never be loaded by the page
//! as code. The policy names the canonical origin from the member
//! directory, never anything a request carries.

use std::io;
use std::time::Duration;

use stratum_node_core::Sha256Digest;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::http::{Conn, ConnectionEnd};

/// The path every asset is served under, before the build identifier.
const ASSET_PREFIX: &str = "/_stratum/assets/";

/// The path prefix the gate keeps for itself: nothing at or under it is
/// ever forwarded.
const RESERVED: &str = "/_stratum";

/// The token in `index.html` that stands for the asset path of this build.
const TOKEN: &[u8] = b"{{assets}}";

/// How many hexadecimal digits of the digest make the build identifier.
const BUILD_ID_HEX_DIGITS: usize = 16;

/// The fields every asset answer carries after its entity tag, 200 and 304
/// alike. An asset opened as a document is sandboxed and loads nothing.
const ASSET_FIELDS: &str = "Cache-Control: public, max-age=31536000, immutable\r\n\
    X-Content-Type-Options: nosniff\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Referrer-Policy: no-referrer\r\n\
    Content-Security-Policy: default-src 'none'; sandbox; frame-ancestors 'none'\r\n";

/// The fields the page carries after its `Content-Security-Policy`.
const PAGE_FIELDS: &str = "X-Content-Type-Options: nosniff\r\n\
    X-Frame-Options: DENY\r\n\
    Referrer-Policy: no-referrer\r\n\
    Cross-Origin-Opener-Policy: same-origin\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()\r\n";

/// One file of the dist, as embedded.
#[derive(Clone, Copy)]
pub(crate) struct DistFile {
    /// The file's name in `web-dist/`, and in its URL for an asset.
    pub(crate) name: &'static str,
    /// The exact `Content-Type` it is served with.
    pub(crate) content_type: &'static str,
    /// The file's bytes.
    pub(crate) bytes: &'static [u8],
}

/// The dist built into this binary, in the order the build identifier
/// hashes it: the page first, then the four assets.
const EMBEDDED: [DistFile; 5] = [
    DistFile {
        name: "index.html",
        content_type: "text/html; charset=utf-8",
        bytes: include_bytes!("../web-dist/index.html"),
    },
    DistFile {
        name: "app.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("../web-dist/app.css"),
    },
    DistFile {
        name: "boot.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../web-dist/boot.js"),
    },
    DistFile {
        name: "stratum_web.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../web-dist/stratum_web.js"),
    },
    DistFile {
        name: "stratum_web_bg.wasm",
        content_type: "application/wasm",
        bytes: include_bytes!("../web-dist/stratum_web_bg.wasm"),
    },
];

/// An asset with the entity tag it is served under.
struct Asset {
    file: DistFile,
    /// The file's own SHA-256 in hex, quoted: a strong entity tag.
    etag: String,
}

/// Which asset a request names. Only [`WebSurface::resolve`] makes one, so
/// it always names an asset of the surface that made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AssetId(usize);

/// What a request target names on the web surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebTarget {
    /// `/`: the page.
    Page,
    /// `/_stratum/assets/<build-id>/<name>`.
    Asset(AssetId),
}

/// A response the web surface produces: its head, and the body a `GET`
/// carries after it.
pub(crate) struct WebResponse<'a> {
    pub(crate) status: u16,
    /// What the request log calls this answer.
    pub(crate) decision: &'static str,
    pub(crate) head: Vec<u8>,
    /// Empty for a 304.
    pub(crate) body: &'a [u8],
}

/// The embedded front page and its assets, with what is computed from them
/// once when the gate starts.
pub(crate) struct WebSurface {
    build_id: String,
    /// `index.html` with every token replaced.
    page: Vec<u8>,
    assets: Vec<Asset>,
}

impl std::fmt::Debug for WebSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSurface")
            .field("build_id", &self.build_id)
            .finish_non_exhaustive()
    }
}

impl WebSurface {
    /// The surface built into this binary.
    pub(crate) fn embedded() -> Self {
        Self::new(&EMBEDDED)
    }

    /// A surface over `files`: the page first, then the assets.
    fn new(files: &[DistFile; 5]) -> Self {
        let build_id = build_id(files);
        let [page, assets @ ..] = files;
        let asset_path = format!("{ASSET_PREFIX}{build_id}");
        Self {
            page: replace_all(page.bytes, TOKEN, asset_path.as_bytes()),
            assets: assets
                .iter()
                .map(|&file| Asset {
                    file,
                    etag: format!("\"{}\"", Sha256Digest::of(file.bytes).to_hex()),
                })
                .collect(),
            build_id,
        }
    }

    /// The build identifier: 16 lower-case hexadecimal digits.
    pub(crate) fn build_id(&self) -> &str {
        &self.build_id
    }

    /// Whether `path` (a target without its query) belongs to the web
    /// surface: `/`, or anything at or under `/_stratum`. Such a request is
    /// answered here or refused 404; it is never forwarded.
    pub(crate) fn owns(path: &str) -> bool {
        path == "/"
            || path
                .strip_prefix(RESERVED)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    /// What `target`, the request target exactly as received, names: the
    /// page for `/`, an asset for `/_stratum/assets/<build-id>/<name>` with
    /// this build's identifier and one of the four asset names. Compared
    /// byte for byte: a query, another identifier, another name, an encoded
    /// character, an extra or empty segment or a trailing `/` names nothing.
    pub(crate) fn resolve(&self, target: &str) -> Option<WebTarget> {
        if target == "/" {
            return Some(WebTarget::Page);
        }
        let name = target
            .strip_prefix(ASSET_PREFIX)?
            .strip_prefix(self.build_id.as_str())?
            .strip_prefix('/')?;
        self.assets
            .iter()
            .position(|asset| asset.file.name == name)
            .map(|index| WebTarget::Asset(AssetId(index)))
    }

    /// The answer to a `GET` or `HEAD` of the page. `origin` is the
    /// canonical origin from the member directory.
    pub(crate) fn page(&self, origin: &str, end: ConnectionEnd) -> WebResponse<'_> {
        let mut head = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             Cache-Control: no-store\r\n\
             Content-Security-Policy: {}\r\n\
             {PAGE_FIELDS}",
            EMBEDDED[0].content_type,
            self.page.len(),
            page_policy(origin),
        );
        finish_head(&mut head, end);
        WebResponse {
            status: 200,
            decision: "web_page",
            head: head.into_bytes(),
            body: &self.page,
        }
    }

    /// The answer to a `GET` or `HEAD` of an asset: 304 when one of the
    /// request's `If-None-Match` values names the asset's entity tag, 200
    /// otherwise.
    pub(crate) fn asset<'a>(
        &self,
        id: AssetId,
        if_none_match: impl Iterator<Item = &'a str>,
        end: ConnectionEnd,
    ) -> WebResponse<'_> {
        let asset = &self.assets[id.0];
        if none_match_names(if_none_match, &asset.etag) {
            let mut head = format!(
                "HTTP/1.1 304 Not Modified\r\nETag: {}\r\n{ASSET_FIELDS}",
                asset.etag
            );
            finish_head(&mut head, end);
            return WebResponse {
                status: 304,
                decision: "web_not_modified",
                head: head.into_bytes(),
                body: &[],
            };
        }
        let mut head = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: {}\r\n\
             Content-Length: {}\r\n\
             ETag: {}\r\n\
             {ASSET_FIELDS}",
            asset.file.content_type,
            asset.file.bytes.len(),
            asset.etag,
        );
        finish_head(&mut head, end);
        WebResponse {
            status: 200,
            decision: "web_asset",
            head: head.into_bytes(),
            body: asset.file.bytes,
        }
    }
}

/// Ends a response head: `Connection: close` when the connection ends, then
/// the blank line.
fn finish_head(head: &mut String, end: ConnectionEnd) {
    if end == ConnectionEnd::Close {
        head.push_str("Connection: close\r\n");
    }
    head.push_str("\r\n");
}

/// The build identifier of `files`: the first 16 lower-case hexadecimal
/// digits of the SHA-256 over the files in order, each preceded by its
/// name, a NUL, its length in decimal and a line feed.
fn build_id(files: &[DistFile]) -> String {
    let mut input = Vec::new();
    for file in files {
        input.extend_from_slice(file.name.as_bytes());
        input.push(0);
        input.extend_from_slice(file.bytes.len().to_string().as_bytes());
        input.push(b'\n');
        input.extend_from_slice(file.bytes);
    }
    let mut digest = Sha256Digest::of(&input).to_hex();
    digest.truncate(BUILD_ID_HEX_DIGITS);
    digest
}

/// `source` with every occurrence of `token` replaced by `with`.
fn replace_all(source: &[u8], token: &[u8], with: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.windows(token.len()).position(|w| w == token) {
        out.extend_from_slice(&rest[..at]);
        out.extend_from_slice(with);
        rest = &rest[at + token.len()..];
    }
    out.extend_from_slice(rest);
    out
}

/// The page's `Content-Security-Policy` for the canonical `origin`.
///
/// Script and style come from the asset path of that origin and from
/// nowhere else: not `'self'`, because members' files share the origin, and
/// not inline. `'wasm-unsafe-eval'` lets the page compile its own
/// WebAssembly module and nothing more. The origin is the directory's,
/// which holds only a scheme and an authority of letters, digits and
/// `-.:[]`, so it cannot end a directive.
fn page_policy(origin: &str) -> String {
    format!(
        "default-src 'none'; \
         script-src {origin}{ASSET_PREFIX} 'wasm-unsafe-eval'; \
         script-src-attr 'none'; \
         style-src {origin}{ASSET_PREFIX}; \
         style-src-attr 'none'; \
         connect-src 'self'; \
         img-src blob:; \
         object-src 'none'; \
         frame-src 'none'; \
         worker-src 'none'; \
         base-uri 'none'; \
         form-action 'none'; \
         frame-ancestors 'none'; \
         require-trusted-types-for 'script'; \
         trusted-types 'none'"
    )
}

/// Whether any `If-None-Match` value names `etag` (quoted, strong). The
/// comparison is the weak one the field calls for, so `W/"…"` matches, and
/// `*` matches any asset.
fn none_match_names<'a>(mut values: impl Iterator<Item = &'a str>, etag: &str) -> bool {
    values.any(|value| {
        value.split(',').any(|candidate| {
            let candidate = candidate.trim_matches([' ', '\t']);
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
        })
    })
}

/// Writes `head` and then `body` to the caller. Each write must make
/// progress within `stall`, and the whole answer must be written within
/// `total`: the routes are unsigned, so a caller that reads slowly, however
/// steadily, cannot hold its connection for longer than that.
///
/// # Errors
///
/// [`io::ErrorKind::TimedOut`] when a write stalls or `total` passes, or
/// the socket's own error. The connection must then be closed.
pub(crate) async fn write<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Conn<S>,
    head: &[u8],
    body: &[u8],
    stall: Duration,
    total: Duration,
) -> io::Result<()> {
    let both = async {
        conn.write_all_within(head, stall).await?;
        conn.write_all_within(body, stall).await
    };
    match tokio::time::timeout(total, both).await {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "answer missed its deadline",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    const ORIGIN: &str = "https://stratum.example";

    fn sample() -> [DistFile; 5] {
        let file = |name, content_type, bytes| DistFile {
            name,
            content_type,
            bytes,
        };
        [
            file(
                "index.html",
                "text/html; charset=utf-8",
                b"<link href=\"{{assets}}/app.css\"><script src=\"{{assets}}/boot.js\"></script>",
            ),
            file("app.css", "text/css; charset=utf-8", b"body{}"),
            file("boot.js", "text/javascript; charset=utf-8", b"init();"),
            file("stratum_web.js", "text/javascript; charset=utf-8", b"x"),
            file("stratum_web_bg.wasm", "application/wasm", b"\0asm"),
        ]
    }

    fn text(response: &WebResponse<'_>) -> String {
        String::from_utf8(response.head.clone()).expect("head is ascii")
    }

    /// The build identifier is the documented digest, checked against a
    /// value computed outside this crate
    /// (`printf 'a\0001\nxb\0000\n' | sha256sum`), and it changes with any
    /// file's name, length or bytes.
    #[test]
    fn build_id_is_the_documented_digest() {
        let file = |name, bytes| DistFile {
            name,
            content_type: "",
            bytes,
        };
        let id = build_id(&[file("a", b"x"), file("b", b"")]);
        assert_eq!(
            id, "1a9677e1ba7eb57a",
            "name, NUL, decimal length, line feed, bytes; in order"
        );
        assert_eq!(id.len(), 16, "sixteen digits");
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "lower-case hex: {id}"
        );
        // The length prefix keeps a byte moved between files from hashing
        // the same.
        assert_ne!(
            build_id(&[file("a", b"xy"), file("b", b"")]),
            build_id(&[file("a", b"x"), file("b", b"y")]),
            "a byte moved across a file boundary"
        );
        assert_ne!(
            id,
            build_id(&[file("b", b""), file("a", b"x")]),
            "order matters"
        );
    }

    #[test]
    fn every_token_is_replaced_and_nothing_else() {
        let web = WebSurface::new(&sample());
        let id = web.build_id();
        let page = String::from_utf8(web.page.clone()).expect("utf-8");
        assert_eq!(
            page,
            format!(
                "<link href=\"/_stratum/assets/{id}/app.css\"><script src=\"/_stratum/assets/{id}/boot.js\"></script>"
            ),
            "both tokens"
        );
        assert_eq!(
            replace_all(b"{{assets}{{assets}}}", TOKEN, b"X"),
            b"{{assets}X}",
            "only the whole token"
        );
    }

    #[test]
    fn only_exact_targets_resolve() {
        let web = WebSurface::new(&sample());
        let id = web.build_id().to_owned();
        assert_eq!(web.resolve("/"), Some(WebTarget::Page), "the page");
        for name in [
            "app.css",
            "boot.js",
            "stratum_web.js",
            "stratum_web_bg.wasm",
        ] {
            assert!(
                matches!(
                    web.resolve(&format!("/_stratum/assets/{id}/{name}")),
                    Some(WebTarget::Asset(_))
                ),
                "{name}"
            );
        }
        let other_id = "0".repeat(16);
        for target in [
            "/?".to_owned(),
            "/?x".to_owned(),
            "//".to_owned(),
            "/index.html".to_owned(),
            "/_stratum".to_owned(),
            "/_stratum/".to_owned(),
            "/_stratum/assets".to_owned(),
            "/_stratum/assets/".to_owned(),
            format!("/_stratum/assets/{id}"),
            format!("/_stratum/assets/{id}/"),
            format!("/_stratum/assets/{id}/index.html"),
            format!("/_stratum/assets/{id}/app.css/"),
            format!("/_stratum/assets/{id}/app.css?v=1"),
            format!("/_stratum/assets/{id}/APP.CSS"),
            format!("/_stratum/assets/{id}//app.css"),
            format!("/_stratum/assets//{id}/app.css"),
            format!("/_stratum/assets/{id}/../{id}/app.css"),
            format!("/_stratum/assets/{id}/./app.css"),
            format!("/_stratum/assets/{id}%2fapp.css"),
            format!("/_stratum/assets/{id}/app%2ecss"),
            format!("/_stratum/assets/{}/app.css", id.to_uppercase()),
            format!("/_stratum/assets/{other_id}/app.css"),
            format!("/_stratum/assets/{}/app.css", &id[..15]),
            format!("/_stratum/assets/{id}0/app.css"),
        ] {
            assert_eq!(web.resolve(&target), None, "{target}");
        }
    }

    #[test]
    fn the_surface_owns_the_root_and_the_reserved_prefix_only() {
        for path in ["/", "/_stratum", "/_stratum/", "/_stratum/assets/x/y"] {
            assert!(WebSurface::owns(path), "{path}");
        }
        for path in [
            "//",
            "/index.html",
            "/_stratumx",
            "/_stratum.acl",
            "/pods/_stratum/x",
            "/api/v1/catalogue",
        ] {
            assert!(!WebSurface::owns(path), "{path}");
        }
    }

    /// The page's fields, exactly and in order, and a policy that names the
    /// given origin's asset path for script and style and never `'self'`.
    #[test]
    fn page_head_is_exact() {
        let web = WebSurface::new(&sample());
        let response = web.page(ORIGIN, ConnectionEnd::KeepAlive);
        assert_eq!(response.status, 200, "status");
        assert_eq!(response.body, web.page.as_slice(), "the substituted page");
        assert_eq!(
            text(&response),
            format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\n\
                 Cache-Control: no-store\r\n\
                 Content-Security-Policy: default-src 'none'; script-src https://stratum.example/_stratum/assets/ 'wasm-unsafe-eval'; script-src-attr 'none'; style-src https://stratum.example/_stratum/assets/; style-src-attr 'none'; connect-src 'self'; img-src blob:; object-src 'none'; frame-src 'none'; worker-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'; trusted-types 'none'\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 X-Frame-Options: DENY\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Cross-Origin-Opener-Policy: same-origin\r\n\
                 Cross-Origin-Resource-Policy: same-origin\r\n\
                 Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()\r\n\
                 \r\n",
                web.page.len()
            ),
            "head"
        );
        let closing = text(&web.page(ORIGIN, ConnectionEnd::Close));
        assert!(
            closing.ends_with("usb=()\r\nConnection: close\r\n\r\n"),
            "close: {closing}"
        );
    }

    #[test]
    fn asset_head_is_exact_and_conditional() {
        let web = WebSurface::new(&sample());
        let Some(WebTarget::Asset(id)) =
            web.resolve(&format!("/_stratum/assets/{}/app.css", web.build_id()))
        else {
            panic!("app.css resolves");
        };
        let etag = format!("\"{}\"", Sha256Digest::of(b"body{}").to_hex());
        let response = web.asset(id, std::iter::empty(), ConnectionEnd::KeepAlive);
        assert_eq!(response.status, 200, "status");
        assert_eq!(response.body, b"body{}", "body");
        assert_eq!(
            text(&response),
            format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/css; charset=utf-8\r\n\
                 Content-Length: 6\r\n\
                 ETag: {etag}\r\n\
                 Cache-Control: public, max-age=31536000, immutable\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Cross-Origin-Resource-Policy: same-origin\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Content-Security-Policy: default-src 'none'; sandbox; frame-ancestors 'none'\r\n\
                 \r\n"
            ),
            "head"
        );
        let weak = format!("W/{etag}");
        let listed = format!("\"other\", {etag}");
        for hit in [etag.as_str(), weak.as_str(), listed.as_str(), "*"] {
            let response = web.asset(id, [hit].into_iter(), ConnectionEnd::KeepAlive);
            assert_eq!(response.status, 304, "{hit}");
            assert!(response.body.is_empty(), "{hit}: no body");
            assert_eq!(
                text(&response),
                format!(
                    "HTTP/1.1 304 Not Modified\r\n\
                     ETag: {etag}\r\n\
                     Cache-Control: public, max-age=31536000, immutable\r\n\
                     X-Content-Type-Options: nosniff\r\n\
                     Cross-Origin-Resource-Policy: same-origin\r\n\
                     Referrer-Policy: no-referrer\r\n\
                     Content-Security-Policy: default-src 'none'; sandbox; frame-ancestors 'none'\r\n\
                     \r\n"
                ),
                "{hit}: head"
            );
        }
        let unquoted = etag.trim_matches('"').to_owned();
        for miss in ["\"other\"", unquoted.as_str(), ""] {
            let response = web.asset(id, [miss].into_iter(), ConnectionEnd::KeepAlive);
            assert_eq!(response.status, 200, "{miss:?}");
        }
        // A second field line is read too.
        let response = web.asset(
            id,
            ["\"other\"", etag.as_str()].into_iter(),
            ConnectionEnd::KeepAlive,
        );
        assert_eq!(response.status, 304, "second field line");
    }

    /// The whole-answer deadline ends a write to a caller that keeps
    /// reading, but too slowly: the stall bound alone would never fire.
    #[tokio::test]
    async fn a_slow_reader_is_cut_off_at_the_whole_answer_deadline() {
        let (ours, mut theirs) = tokio::io::duplex(64);
        let mut conn = Conn::new(ours);
        let reader = tokio::spawn(async move {
            let mut chunk = [0u8; 16];
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if matches!(theirs.read(&mut chunk).await, Ok(0) | Err(_)) {
                    break;
                }
            }
        });
        let err = write(
            &mut conn,
            b"head",
            &vec![0u8; 64 * 1024],
            Duration::from_secs(5),
            Duration::from_millis(300),
        )
        .await
        .expect_err("64 KiB at 16 bytes per 20 ms does not fit in 300 ms");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "kind");
        drop(conn);
        reader.await.expect("reader ends");
    }

    #[tokio::test]
    async fn head_then_body_are_written_in_order() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        let mut conn = Conn::new(ours);
        write(
            &mut conn,
            b"head\r\n\r\n",
            b"body",
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect("written");
        drop(conn);
        let mut got = Vec::new();
        theirs.read_to_end(&mut got).await.expect("read");
        assert_eq!(got, b"head\r\n\r\nbody", "bytes");
    }
}
