//! Loopback-only `http://` URLs in the one canonical form the node checks.

use std::fmt;
use std::str::FromStr;

/// The hosts the node's loopback request policy accepts in `Host`.
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "[::1]", "localhost"];

/// The port assumed when a URL names none, the scheme default for `http`.
const DEFAULT_HTTP_PORT: u16 = 80;

/// A plain-HTTP URL whose host is a loopback literal, kept in canonical form.
///
/// Step 1 has no TLS, so the client refuses to talk to anything but the
/// local machine. The accepted hosts are exactly the three the node accepts
/// in its `Host` header: `127.0.0.1`, `[::1]` and `localhost` (lowercase).
/// The port is always explicit in the canonical form (`80` when omitted),
/// because the node rebuilds the URL it verifies signatures against as
/// `http://<Host header><path>` and the client sends `Host: <host>:<port>`.
///
/// A path is kept when present. Commands that talk to the API need a bare
/// origin ([`is_origin`](Self::is_origin)); `stratum sign-challenge` uses the
/// path as the exact claim URL. User information, queries, fragments,
/// percent signs, whitespace and other non-printable characters are refused.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::LoopbackUrl;
///
/// # fn main() -> Result<(), stratum_node_cli::ParseUrlError> {
/// let url: LoopbackUrl = "http://localhost:7460/".parse()?;
/// assert_eq!(url.authority(), "localhost:7460");
/// assert!(url.is_origin());
/// assert_eq!(url.join("/readyz"), "http://localhost:7460/readyz");
///
/// assert!("http://192.0.2.1:7460".parse::<LoopbackUrl>().is_err());
/// assert!("https://127.0.0.1:7460".parse::<LoopbackUrl>().is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LoopbackUrl {
    host: &'static str,
    port: u16,
    path: String,
}

impl LoopbackUrl {
    /// Returns the host literal: `127.0.0.1`, `[::1]` or `localhost`.
    pub fn host(&self) -> &str {
        self.host
    }

    /// Returns the port, `80` when the URL named none.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns `<host>:<port>`, the value the client sends as `Host`.
    pub fn authority(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// Returns the path, empty for a bare origin. A lone `/` is dropped.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns `true` when the URL has no path beyond an optional `/`.
    pub fn is_origin(&self) -> bool {
        self.path.is_empty()
    }

    /// Returns `http://<host>:<port>` followed by `path`, ignoring any path
    /// this URL carries. `path` should start with `/`.
    pub fn join(&self, path: &str) -> String {
        format!("http://{}{path}", self.authority())
    }

    /// Returns this URL in canonical form, path included.
    pub fn to_url_string(&self) -> String {
        self.join(&self.path)
    }
}

impl fmt::Display for LoopbackUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_url_string())
    }
}

impl FromStr for LoopbackUrl {
    type Err = ParseUrlError;

    /// Parses `http://<loopback host>[:<port>][<path>]`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let rest = text.strip_prefix("http://").ok_or(ParseUrlError::NotHttp)?;
        let (authority, path) = match rest.find('/') {
            Some(index) => rest.split_at(index),
            None => (rest, ""),
        };
        if authority.contains('@') {
            return Err(ParseUrlError::UserInfo);
        }
        let (host_text, port_text) = split_host_port(authority)?;
        let host = LOOPBACK_HOSTS
            .iter()
            .copied()
            .find(|candidate| *candidate == host_text)
            .ok_or(ParseUrlError::NotLoopback)?;
        let port = match port_text {
            None => DEFAULT_HTTP_PORT,
            Some(digits) => parse_port(digits)?,
        };
        if !path
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'?' | b'#' | b'%'))
        {
            return Err(ParseUrlError::InvalidPath);
        }
        let path = if path == "/" { "" } else { path };
        Ok(Self {
            host,
            port,
            path: path.to_owned(),
        })
    }
}

/// Splits an authority into host text and optional port digits.
fn split_host_port(authority: &str) -> Result<(&str, Option<&str>), ParseUrlError> {
    if authority.starts_with('[') {
        let end = authority.find(']').ok_or(ParseUrlError::NotLoopback)?;
        let (host, after) = authority.split_at(end + 1);
        return match after {
            "" => Ok((host, None)),
            _ => after
                .strip_prefix(':')
                .map(|port| (host, Some(port)))
                .ok_or(ParseUrlError::InvalidPort),
        };
    }
    Ok(match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    })
}

/// Parses 1 to 5 ASCII digits naming a port in `1..=65535`.
fn parse_port(digits: &str) -> Result<u16, ParseUrlError> {
    if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ParseUrlError::InvalidPort);
    }
    match digits.parse::<u16>() {
        Ok(0) | Err(_) => Err(ParseUrlError::InvalidPort),
        Ok(port) => Ok(port),
    }
}

/// The reasons a URL is refused by [`LoopbackUrl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseUrlError {
    /// The URL does not start with `http://`. Step 1 has no TLS.
    #[error("url must start with http:// (the loopback api has no tls)")]
    NotHttp,
    /// The host is not `127.0.0.1`, `[::1]` or `localhost`.
    #[error("url host must be 127.0.0.1, [::1] or localhost")]
    NotLoopback,
    /// The port is not a number from 1 to 65535.
    #[error("url port must be a number from 1 to 65535")]
    InvalidPort,
    /// The URL carries user information (`user@host`).
    #[error("url must not contain user information")]
    UserInfo,
    /// The path holds a query, fragment, percent sign, space or control
    /// character.
    #[error("url path must be printable ascii without query, fragment or percent-encoding")]
    InvalidPath,
}
