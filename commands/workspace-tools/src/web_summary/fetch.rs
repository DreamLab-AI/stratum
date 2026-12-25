//! Web page fetching + basic HTML text extraction, ported from
//! `fetch_url_content()` in the Python source.

use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

pub async fn get(raw: &str) -> Result<(String, bool), &'static str> {
    let url = crate::network::public_url(raw).ok_or("Use a public HTTPS URL")?;
    let response = crate::network::client(true)
        .map_err(|_| "Proxy unavailable")?
        .get(url)
        .timeout(Duration::from_secs(30))
        .header("User-Agent", "Stratum-Web-Summary/1")
        .send()
        .await
        .map_err(|_| "Workspace egress failed")?;
    let html = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    let bytes = crate::network::read(response).await?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), html))
}
const MAX_CONTENT_CHARS: usize = 50_000;

static SCRIPT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<script[^>]*>.*?</script>").expect("valid regex"));
static STYLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<style[^>]*>.*?</style>").expect("valid regex"));
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid regex"));
static WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Strip `<script>`/`<style>` blocks and remaining tags, then collapse
/// whitespace — matching the Python regex pipeline exactly.
pub fn strip_html(html: &str) -> String {
    let no_script = SCRIPT_RE.replace_all(html, "");
    let no_style = STYLE_RE.replace_all(&no_script, "");
    let no_tags = TAG_RE.replace_all(&no_style, " ");
    WHITESPACE_RE.replace_all(&no_tags, " ").trim().to_string()
}

/// Fetch a URL and return the same JSON shape as the Python
/// `fetch_url_content()` coroutine.
pub async fn fetch_url_content(url: &str) -> Value {
    let (body, html) = match get(url).await {
        Ok(data) => data,
        Err(error) => return json!({"success":false,"error":error}),
    };
    let final_url = url;
    if html {
        let text = strip_html(&body);
        json!({
            "success": true,
            "content": truncate_chars(&text, MAX_CONTENT_CHARS),
            "content_type": "html",
            "url": final_url,
        })
    } else {
        json!({
            "success": true,
            "content": truncate_chars(&body, MAX_CONTENT_CHARS),
            "content_type": "text",
            "url": final_url,
        })
    }
}

/// Matches `is_youtube_url()` in the Python source.
pub fn is_youtube_url(url: &str) -> bool {
    crate::network::public_url(url).is_some_and(|u| {
        matches!(
            u.domain(),
            Some("www.youtube.com" | "m.youtube.com" | "youtube.com" | "youtu.be")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_html_removes_script_and_style_blocks() {
        let html = "<html><head><style>body{color:red}</style><script>alert(1)</script></head><body><p>Hello <b>world</b></p></body></html>";
        assert_eq!(strip_html(html), "Hello world");
    }

    #[test]
    fn strip_html_collapses_whitespace() {
        let html = "<p>Line one</p>\n\n<p>Line   two</p>";
        assert_eq!(strip_html(html), "Line one Line two");
    }

    #[test]
    fn is_youtube_url_matches_both_domains() {
        assert!(is_youtube_url("https://www.youtube.com/watch?v=abc"));
        assert!(is_youtube_url("https://youtu.be/abc"));
        assert!(!is_youtube_url("https://example.com"));
    }
}
