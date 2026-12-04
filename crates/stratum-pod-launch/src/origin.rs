//! The canonical origin read from the `canonical-origin` control file.

use std::fmt;
use std::net::Ipv4Addr;

/// The node's canonical origin: a lowercase `https://` or `http://` scheme,
/// a host and an optional port, with nothing after it.
///
/// It is the one origin the pod server mints URLs for and matches signed
/// requests against, so it is held in exactly the form the controller wrote.
/// The constructors accept only the canonical serialisation of an origin;
/// they never normalise, because a normalised origin would differ from the
/// bytes every other component compares with.
///
/// The rules:
///
/// - the scheme is `https` or `http`, in lowercase;
/// - the host is a DNS name of lowercase letters, digits and hyphens (labels
///   of 1 to 63 characters, neither starting nor ending with a hyphen, at
///   most 253 characters in all, no trailing dot), or a dotted IPv4 address
///   without leading zeros; IPv6 literals are refused;
/// - a port, if present, is 1 to 65535 without leading zeros and is not the
///   scheme's default (443 for `https`, 80 for `http`);
/// - there is no user information, path (not even `/`), query or fragment.
///
/// # Examples
///
/// ```
/// use stratum_pod_launch::CanonicalOrigin;
///
/// let origin = CanonicalOrigin::from_file_contents(b"https://pod.example:8443\n")?;
/// assert_eq!(origin.as_str(), "https://pod.example:8443");
///
/// assert!(CanonicalOrigin::from_file_contents(b"https://pod.example/\n").is_err());
/// # Ok::<(), stratum_pod_launch::OriginError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CanonicalOrigin(String);

/// Why a canonical origin was refused.
///
/// No variant carries the refused text, so a message built from one is safe
/// to log whatever the file contained.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OriginError {
    /// The file contents are not ASCII text.
    #[error("the origin is not ASCII text")]
    NotAscii,
    /// The file does not end with a newline.
    #[error("the origin must be followed by a newline")]
    MissingNewline,
    /// The file holds more than one line, or a carriage return.
    #[error("the file must hold exactly one line")]
    NotOneLine,
    /// The scheme is not a lowercase `https://` or `http://`.
    #[error("the origin must start with https:// or http:// in lowercase")]
    Scheme,
    /// The authority carries user information (`user@`).
    #[error("the origin must not carry user information")]
    UserInfo,
    /// Something follows the authority: a path, a query or a fragment.
    #[error("the origin must not have a path, query or fragment, not even a trailing slash")]
    TrailingParts,
    /// The host is empty, malformed, not lowercase or an IPv6 literal.
    #[error("the host must be a lowercase DNS name or a dotted IPv4 address")]
    Host,
    /// The port is malformed, out of range, zero-padded or the default.
    #[error("the port must be 1 to 65535, without leading zeros, and not the scheme's default")]
    Port,
}

/// Longest DNS name accepted, in characters.
const MAX_HOST_LEN: usize = 253;
/// Longest DNS label accepted, in characters.
const MAX_LABEL_LEN: usize = 63;

impl CanonicalOrigin {
    /// Parses the contents of the `canonical-origin` control file: one origin
    /// followed by exactly one newline.
    ///
    /// # Errors
    ///
    /// Returns an [`OriginError`] if the contents are not one line ending in
    /// a newline, or if the line is not a canonical origin under the rules
    /// on [`CanonicalOrigin`].
    pub fn from_file_contents(contents: &[u8]) -> Result<Self, OriginError> {
        let text = std::str::from_utf8(contents).map_err(|_| OriginError::NotAscii)?;
        if !text.is_ascii() {
            return Err(OriginError::NotAscii);
        }
        let Some(line) = text.strip_suffix('\n') else {
            if text.contains('\r') {
                return Err(OriginError::NotOneLine);
            }
            return Err(OriginError::MissingNewline);
        };
        if line.contains(['\n', '\r']) {
            return Err(OriginError::NotOneLine);
        }
        Self::parse(line)
    }

    /// Parses an origin with no newline.
    ///
    /// # Errors
    ///
    /// Returns an [`OriginError`] if `text` is not a canonical origin under
    /// the rules on [`CanonicalOrigin`].
    pub fn parse(text: &str) -> Result<Self, OriginError> {
        if !text.is_ascii() {
            return Err(OriginError::NotAscii);
        }
        if text.contains(['\n', '\r']) {
            return Err(OriginError::NotOneLine);
        }
        let (authority, default_port) = if let Some(rest) = text.strip_prefix("https://") {
            (rest, 443)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (rest, 80)
        } else {
            return Err(OriginError::Scheme);
        };
        if authority.contains('@') {
            return Err(OriginError::UserInfo);
        }
        if authority.contains(['/', '?', '#', '\\']) {
            return Err(OriginError::TrailingParts);
        }
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        check_host(host)?;
        if let Some(port) = port {
            check_port(port, default_port)?;
        }
        Ok(Self(text.to_owned()))
    }

    /// The origin as text, without a newline.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CanonicalOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for CanonicalOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CanonicalOrigin").field(&self.0).finish()
    }
}

fn check_host(host: &str) -> Result<(), OriginError> {
    if host.is_empty() || host.len() > MAX_HOST_LEN || host.starts_with('[') {
        return Err(OriginError::Host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    for label in &labels {
        let valid = !label.is_empty()
            && label.len() <= MAX_LABEL_LEN
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !valid {
            return Err(OriginError::Host);
        }
    }
    // A host whose last label is numeric is read as an IPv4 address by URL
    // parsers, so it must be one, written the way `Ipv4Addr` writes it.
    let last_is_numeric = labels
        .last()
        .is_some_and(|label| label.bytes().all(|b| b.is_ascii_digit()));
    if last_is_numeric {
        let canonical = host
            .parse::<Ipv4Addr>()
            .is_ok_and(|addr| addr.to_string() == host);
        if !canonical {
            return Err(OriginError::Host);
        }
    }
    Ok(())
}

fn check_port(port: &str, default_port: u16) -> Result<(), OriginError> {
    if port.is_empty() || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OriginError::Port);
    }
    match port.parse::<u16>() {
        Ok(value) if value != default_port => Ok(()),
        _ => Err(OriginError::Port),
    }
}
