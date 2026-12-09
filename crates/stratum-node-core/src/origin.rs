//! The rule for an `https://` origin as Stratum writes one, shared by the
//! configuration validator and the gate so that both refuse exactly the
//! same texts.
//!
//! An origin here is `https://` and an authority: a lower-case DNS name, or
//! an IPv6 literal in brackets written as RFC 5952 writes it, with an
//! optional port between 1 and 65535 that is not the default 443. No user
//! information, path, query, fragment or trailing slash, and no whitespace
//! or control character. That is how a browser serialises an origin, so an
//! origin that passes is compared with a request's `Origin` byte for byte.

use std::net::Ipv6Addr;

/// Most entries `node.browser_origins` may hold, and so the most browser
/// origins a directory may list: 8.
pub const MAX_BROWSER_ORIGINS: usize = 8;

/// Why a text is not an origin as [`check_https_origin`] accepts one. The
/// messages are lower case, name no value, and are what the configuration
/// validator reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HttpsOriginError {
    /// The text does not start with `https://`.
    #[error("must start with \"https://\"")]
    NotHttps,
    /// The authority is followed by a path, a query, a fragment or a
    /// trailing slash.
    #[error("must be an origin with no path, query, fragment or trailing slash")]
    NotAnOrigin,
    /// The authority holds user information (`@`).
    #[error("must not contain user information")]
    UserInfo,
    /// The text holds whitespace or a control character.
    #[error("must not contain whitespace or control characters")]
    Whitespace,
    /// An IPv6 literal is opened with `[` and never closed.
    #[error("has an unterminated ipv6 literal")]
    UnterminatedIpv6,
    /// Something other than a port follows an IPv6 literal.
    #[error("has text after the ipv6 literal")]
    AfterIpv6,
    /// An IPv6 literal is valid but not written as RFC 5952 writes it.
    #[error("must write the ipv6 address in canonical lowercase form (rfc 5952)")]
    Ipv6NotCanonical,
    /// The host is not a lower-case DNS name or an IPv6 literal.
    #[error("must name a valid lowercase host")]
    Host,
    /// The port is empty, not decimal digits, has a leading zero, or is
    /// outside 1 to 65535.
    #[error("must have a port between 1 and 65535")]
    Port,
    /// The port is the default, 443, which an origin leaves out.
    #[error("must omit the default port 443")]
    DefaultPort,
}

/// Checks that `text` is an `https://` origin as Stratum writes one: the
/// rule of `node.canonical_origin` and of every entry of
/// `node.browser_origins`.
///
/// # Errors
///
/// The first [`HttpsOriginError`] that applies, checked in the order the
/// variants are declared.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{check_https_origin, HttpsOriginError};
///
/// assert_eq!(check_https_origin("https://forum.example"), Ok(()));
/// assert_eq!(check_https_origin("https://[::1]:8443"), Ok(()));
/// assert_eq!(check_https_origin("http://forum.example"), Err(HttpsOriginError::NotHttps));
/// assert_eq!(check_https_origin("https://forum.example/"), Err(HttpsOriginError::NotAnOrigin));
/// assert_eq!(check_https_origin("https://Forum.example"), Err(HttpsOriginError::Host));
/// assert_eq!(check_https_origin("https://forum.example."), Err(HttpsOriginError::Host));
/// assert_eq!(check_https_origin("https://forum.example:"), Err(HttpsOriginError::Port));
/// assert_eq!(check_https_origin("https://forum.example:443"), Err(HttpsOriginError::DefaultPort));
/// ```
pub fn check_https_origin(text: &str) -> Result<(), HttpsOriginError> {
    let authority = text
        .strip_prefix("https://")
        .ok_or(HttpsOriginError::NotHttps)?;
    if authority.contains(['/', '?', '#']) {
        return Err(HttpsOriginError::NotAnOrigin);
    }
    if authority.contains('@') {
        return Err(HttpsOriginError::UserInfo);
    }
    if authority
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(HttpsOriginError::Whitespace);
    }
    let port = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or(HttpsOriginError::UnterminatedIpv6)?;
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':').ok_or(HttpsOriginError::AfterIpv6)?),
        };
        // One spelling per address: the RFC 5952 text form, which is what
        // `Ipv6Addr`'s `Display` writes (lowercase, no leading zeros, the
        // longest run of two or more zero groups compressed).
        match host.parse::<Ipv6Addr>() {
            Ok(addr) if addr.to_string() == host => {}
            Ok(_) => return Err(HttpsOriginError::Ipv6NotCanonical),
            Err(_) => return Err(HttpsOriginError::Host),
        }
        port
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if !is_dns_host(host) {
            return Err(HttpsOriginError::Host);
        }
        port
    };
    if let Some(port) = port {
        let valid = !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && !port.starts_with('0')
            && port.parse::<u16>().is_ok();
        if !valid {
            return Err(HttpsOriginError::Port);
        }
        if port == "443" {
            return Err(HttpsOriginError::DefaultPort);
        }
    }
    Ok(())
}

/// Why a list is not a valid `node.browser_origins`, as
/// [`check_browser_origins`] decides. Entries are numbered from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BrowserOriginsError {
    /// More than [`MAX_BROWSER_ORIGINS`] entries.
    #[error("must hold at most {MAX_BROWSER_ORIGINS} origins, found {found}")]
    TooMany {
        /// How many entries the list holds.
        found: usize,
    },
    /// An entry is the node's canonical origin, from which a request is
    /// same-origin already.
    #[error("entry {entry} must differ from node.canonical_origin")]
    Canonical {
        /// The entry's number.
        entry: usize,
    },
    /// An entry is the empty string.
    #[error("entry {entry} must not be empty")]
    Empty {
        /// The entry's number.
        entry: usize,
    },
    /// An entry fails [`check_https_origin`].
    #[error("entry {entry} {error}")]
    Origin {
        /// The entry's number.
        entry: usize,
        /// Why.
        error: HttpsOriginError,
    },
    /// An entry repeats an earlier one.
    #[error("entry {entry} repeats an earlier entry")]
    Repeated {
        /// The entry's number.
        entry: usize,
    },
}

/// Checks a `node.browser_origins` list: at most [`MAX_BROWSER_ORIGINS`]
/// entries, none equal to `canonical` (when it is given), and each one
/// non-empty, passing [`check_https_origin`], and listed once. The
/// configuration validator and the gate both decide a list by this
/// function.
///
/// # Errors
///
/// [`BrowserOriginsError::TooMany`] first; then
/// [`BrowserOriginsError::Canonical`] for the first entry equal to
/// `canonical`; then, entry by entry, [`BrowserOriginsError::Empty`],
/// [`BrowserOriginsError::Origin`] and [`BrowserOriginsError::Repeated`].
///
/// # Examples
///
/// ```
/// use stratum_node_core::{check_browser_origins, BrowserOriginsError};
///
/// let list = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
/// let canonical = Some("https://stratum.example");
/// assert_eq!(check_browser_origins(canonical, &list(&["https://forum.example"])), Ok(()));
/// assert_eq!(
///     check_browser_origins(canonical, &list(&["https://forum.example", "https://stratum.example"])),
///     Err(BrowserOriginsError::Canonical { entry: 2 }),
/// );
/// assert_eq!(
///     check_browser_origins(None, &list(&["https://forum.example", "https://forum.example"])),
///     Err(BrowserOriginsError::Repeated { entry: 2 }),
/// );
/// ```
pub fn check_browser_origins(
    canonical: Option<&str>,
    origins: &[String],
) -> Result<(), BrowserOriginsError> {
    if origins.len() > MAX_BROWSER_ORIGINS {
        return Err(BrowserOriginsError::TooMany {
            found: origins.len(),
        });
    }
    if let Some(i) = canonical.and_then(|c| origins.iter().position(|o| o == c)) {
        return Err(BrowserOriginsError::Canonical { entry: i + 1 });
    }
    for (i, origin) in origins.iter().enumerate() {
        let entry = i + 1;
        if origin.is_empty() {
            return Err(BrowserOriginsError::Empty { entry });
        }
        check_https_origin(origin).map_err(|error| BrowserOriginsError::Origin { entry, error })?;
        if origins[..i].contains(origin) {
            return Err(BrowserOriginsError::Repeated { entry });
        }
    }
    Ok(())
}

/// A lower-case DNS name: labels of 1 to 63 lower-case letters, digits and
/// hyphens, not starting or ending with a hyphen, 253 bytes at most, and no
/// empty label (so no trailing dot).
fn is_dns_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_refused_by_kind() {
        for (text, want) in [
            ("", HttpsOriginError::NotHttps),
            ("null", HttpsOriginError::NotHttps),
            ("*", HttpsOriginError::NotHttps),
            ("https://", HttpsOriginError::Host),
            ("https://a.example?x", HttpsOriginError::NotAnOrigin),
            ("https://a.example#x", HttpsOriginError::NotAnOrigin),
            ("https://u@a.example", HttpsOriginError::UserInfo),
            ("https://a .example", HttpsOriginError::Whitespace),
            ("https://[::1", HttpsOriginError::UnterminatedIpv6),
            ("https://[::1]x", HttpsOriginError::AfterIpv6),
            (
                "https://[0:0:0:0:0:0:0:1]",
                HttpsOriginError::Ipv6NotCanonical,
            ),
            ("https://[zz]", HttpsOriginError::Host),
            ("https://*.a.example", HttpsOriginError::Host),
            ("https://a..example", HttpsOriginError::Host),
            ("https://-a.example", HttpsOriginError::Host),
            ("https://fo[o].example", HttpsOriginError::Host),
            ("https://a.example:0", HttpsOriginError::Port),
            ("https://a.example:08443", HttpsOriginError::Port),
            ("https://a.example:65536", HttpsOriginError::Port),
            ("https://a.example:+1", HttpsOriginError::Port),
        ] {
            assert_eq!(check_https_origin(text), Err(want), "{text:?}");
        }
        for text in [
            "https://a.example",
            "https://a.example:8443",
            "https://192.0.2.7",
            "https://[2001:db8::1]:8443",
            "https://xn--frum-1qa.example",
        ] {
            assert_eq!(check_https_origin(text), Ok(()), "{text}");
        }
    }

    #[test]
    fn lists_refused_in_order() {
        let nine: Vec<String> = (0..9).map(|i| format!("https://f{i}.example")).collect();
        assert_eq!(
            check_browser_origins(None, &nine),
            Err(BrowserOriginsError::TooMany { found: 9 })
        );
        let list = vec!["http://x".to_owned(), "https://c.example".to_owned()];
        assert_eq!(
            check_browser_origins(Some("https://c.example"), &list),
            Err(BrowserOriginsError::Canonical { entry: 2 }),
            "the canonical origin before the entries"
        );
        assert_eq!(
            check_browser_origins(None, &list),
            Err(BrowserOriginsError::Origin {
                entry: 1,
                error: HttpsOriginError::NotHttps
            })
        );
        assert_eq!(
            check_browser_origins(None, &[String::new()]),
            Err(BrowserOriginsError::Empty { entry: 1 })
        );
        assert_eq!(
            check_browser_origins(Some("https://c.example"), &[]),
            Ok(())
        );
    }
}
