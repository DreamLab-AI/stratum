//! The node's canonical origin and the local address a tenant command
//! reaches it on.

use std::fmt;
use std::net::Ipv6Addr;
use std::str::FromStr;

use crate::error::CliError;
use crate::tls::TlsOptions;
use crate::url::LoopbackUrl;

/// The scheme of a canonical origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Scheme {
    /// `http://`: only for a node whose canonical origin is itself a local
    /// plain-HTTP address, such as a test deployment.
    Http,
    /// `https://`: the public origin, reached over TLS
    /// ([`GateTarget::over_tls`]) or, on the node's own host, through
    /// `--connect`.
    Https,
}

impl Scheme {
    /// Returns `http` or `https`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    /// Returns the port a URL of this scheme means when it names none.
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// A node's canonical origin: the one origin every signed tenant URL names.
///
/// The gate refuses a signed URL that does not start with exactly this text,
/// and a `Host` other than its authority, so the client keeps the origin in
/// the single spelling the node's configuration allows: `http://` or
/// `https://`, a lowercase DNS name, IPv4 literal or bracketed IPv6 literal
/// in its RFC 5952 form, an optional port that is not the scheme's default,
/// and no user information, path, query or fragment. A single trailing `/`
/// is accepted and dropped.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::CanonicalOrigin;
///
/// # fn main() -> Result<(), stratum_node_cli::ParseOriginError> {
/// let origin: CanonicalOrigin = "https://stratum.visionclaw.pro/".parse()?;
/// assert_eq!(origin.as_str(), "https://stratum.visionclaw.pro");
/// assert_eq!(origin.authority(), "stratum.visionclaw.pro");
/// assert_eq!(origin.url("/pods/"), "https://stratum.visionclaw.pro/pods/");
///
/// assert!("https://Stratum.example".parse::<CanonicalOrigin>().is_err());
/// assert!("https://stratum.example:443".parse::<CanonicalOrigin>().is_err());
/// assert!("https://stratum.example/pods".parse::<CanonicalOrigin>().is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CanonicalOrigin {
    scheme: Scheme,
    host: String,
    port: Option<u16>,
}

impl CanonicalOrigin {
    /// Returns the scheme.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// Returns the host as written: a DNS name, an IPv4 literal or a
    /// bracketed IPv6 literal.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the port, the scheme's default when the origin names none.
    pub fn port(&self) -> u16 {
        self.port.unwrap_or_else(|| self.scheme.default_port())
    }

    /// Returns `<host>` or `<host>:<port>` exactly as the origin writes it:
    /// the value of `Host` on every request to the gate.
    pub fn authority(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    /// Returns the origin text, `<scheme>://<authority>`.
    pub fn as_str(&self) -> String {
        format!("{}://{}", self.scheme.as_str(), self.authority())
    }

    /// Returns the canonical URL of `path`, which should start with `/`:
    /// the URL a tenant request is signed over.
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.as_str())
    }
}

impl fmt::Display for CanonicalOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}

impl FromStr for CanonicalOrigin {
    type Err = ParseOriginError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (scheme, rest) = if let Some(rest) = text.strip_prefix("https://") {
            (Scheme::Https, rest)
        } else if let Some(rest) = text.strip_prefix("http://") {
            (Scheme::Http, rest)
        } else {
            return Err(ParseOriginError::Scheme);
        };
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.contains(['/', '?', '#']) {
            return Err(ParseOriginError::NotAnOrigin);
        }
        if authority.contains('@') {
            return Err(ParseOriginError::UserInfo);
        }
        let (host, port_text) = if let Some(inner) = authority.strip_prefix('[') {
            let (literal, after) = inner.split_once(']').ok_or(ParseOriginError::Host)?;
            let canonical = literal
                .parse::<Ipv6Addr>()
                .is_ok_and(|addr| addr.to_string() == literal);
            if !canonical {
                return Err(ParseOriginError::Host);
            }
            let port = match after {
                "" => None,
                other => Some(other.strip_prefix(':').ok_or(ParseOriginError::Port)?),
            };
            (format!("[{literal}]"), port)
        } else {
            let (host, port) = match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            };
            if !is_dns_host(host) {
                return Err(ParseOriginError::Host);
            }
            (host.to_owned(), port)
        };
        let port = match port_text {
            None => None,
            Some(digits) => {
                let valid = !digits.is_empty()
                    && digits.len() <= 5
                    && digits.bytes().all(|b| b.is_ascii_digit())
                    && !digits.starts_with('0');
                let port = digits
                    .parse::<u16>()
                    .ok()
                    .filter(|_| valid)
                    .ok_or(ParseOriginError::Port)?;
                if port == scheme.default_port() {
                    return Err(ParseOriginError::DefaultPort);
                }
                Some(port)
            }
        };
        Ok(Self { scheme, host, port })
    }
}

/// Returns `true` for a lowercase DNS name or IPv4 literal: dot-separated
/// labels of 1 to 63 characters from `a-z`, `0-9` and `-`, not starting or
/// ending with `-`. The same rule as the node's `node.canonical_origin`.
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

/// The reasons an origin is refused by [`CanonicalOrigin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseOriginError {
    /// The origin does not start with `http://` or `https://`.
    #[error("origin must start with https:// or http://")]
    Scheme,
    /// The origin has a path, query or fragment.
    #[error("origin must have no path, query or fragment")]
    NotAnOrigin,
    /// The origin carries user information.
    #[error("origin must not contain user information")]
    UserInfo,
    /// The host is not a lowercase DNS name, an IPv4 literal or a canonical
    /// bracketed IPv6 literal.
    #[error("origin host must be a lowercase name or address (ipv6 in brackets, rfc 5952 form)")]
    Host,
    /// The port is not a number from 1 to 65535 without leading zeros.
    #[error("origin port must be a number from 1 to 65535")]
    Port,
    /// The port is the scheme's default, which the canonical form omits.
    #[error("origin must omit the scheme's default port")]
    DefaultPort,
}

/// Where a tenant command sends its requests: the canonical origin it signs
/// for, and how it gets there.
///
/// Whatever the transport, the client sends `Host: <canonical authority>`
/// and signs `<canonical origin><path>`, so the gate sees exactly the same
/// request. There are two transports ([`GateTransport`]):
///
/// - **Loopback** ([`GateTarget::new`]): plain HTTP to a loopback literal
///   (an address in `127.0.0.0/8`, `[::1]`, or `localhost`, which is dialled
///   as `127.0.0.1` without a name lookup). Plain HTTP never leaves the
///   machine, because a signed request sent in clear text could be captured
///   and spent.
/// - **TLS** ([`GateTarget::over_tls`]): TLS 1.3 to the host and port of an
///   `https://` origin, with the certificate verified for that host
///   ([`TlsOptions`]).
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{GateTarget, GateTransport, TlsOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // On the node's host: plain HTTP to the gate's loopback listener.
/// let local = GateTarget::new(
///     "https://stratum.example".parse()?,
///     Some("127.0.0.1:7461".parse()?),
/// )?;
/// assert_eq!(local.connect().authority(), "127.0.0.1:7461");
///
/// // From anywhere else: TLS to the public origin.
/// let remote = GateTarget::over_tls("https://stratum.example".parse()?, TlsOptions::new())?;
/// assert!(matches!(remote.transport(), GateTransport::Tls(_)));
/// assert_eq!(remote.origin().url("/pods/"), "https://stratum.example/pods/");
///
/// // `new` never opens TLS: an https:// origin needs a connect address there.
/// assert!(GateTarget::new("https://stratum.example".parse()?, None).is_err());
///
/// // A local http:// origin is reached at its own address.
/// let plain = GateTarget::new("http://127.0.0.1:7461".parse()?, None)?;
/// assert_eq!(plain.connect().authority(), "127.0.0.1:7461");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateTarget {
    origin: CanonicalOrigin,
    route: Route,
}

/// How a [`GateTarget`] is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Loopback(LoopbackUrl),
    Tls(TlsOptions),
}

/// The transport of a [`GateTarget`], as [`GateTarget::transport`] returns
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GateTransport<'a> {
    /// Plain HTTP to this loopback address.
    Loopback(&'a LoopbackUrl),
    /// TLS 1.3 to the canonical origin's own host and port, under these
    /// options.
    Tls(&'a TlsOptions),
}

impl GateTarget {
    /// Builds a loopback target from `--origin` and the optional
    /// `--connect`. This constructor never yields a TLS target; use
    /// [`over_tls`](Self::over_tls) for that.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when an `https://` origin has no connect address,
    /// when an `http://` origin without one is not itself on a loopback
    /// address, or when the connect address has a path.
    pub fn new(origin: CanonicalOrigin, connect: Option<ConnectAddress>) -> Result<Self, CliError> {
        let connect = match connect {
            Some(address) => address.0,
            None => match origin.scheme() {
                Scheme::Https => {
                    return Err(CliError::Usage(format!(
                        "{origin} is an https:// origin and no connect address was given:                          a loopback target needs --connect <host:port>, and the public origin                          is reached over tls instead"
                    )))
                }
                Scheme::Http => format!("http://{}:{}", origin.host(), origin.port())
                    .parse::<LoopbackUrl>()
                    .map_err(|_| {
                        CliError::Usage(format!(
                            "{origin} is plain http:// and not a loopback address, so nothing                              is sent to it; pass --connect <host:port> with a loopback address                              to reach the gate, or use the node's https:// origin"
                        ))
                    })?,
            },
        };
        Ok(Self {
            origin,
            route: Route::Loopback(connect),
        })
    }

    /// Builds a target reached over TLS 1.3 at the host and port of an
    /// `https://` origin.
    ///
    /// The options are checked here, so a root file that cannot be used is
    /// reported before any command runs.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when `origin` is not `https://` (plain HTTP is
    /// only ever sent to loopback) or when the options name a root file
    /// that cannot be read, holds no certificate, or that its group or
    /// others may write.
    pub fn over_tls(origin: CanonicalOrigin, options: TlsOptions) -> Result<Self, CliError> {
        if origin.scheme() != Scheme::Https {
            return Err(CliError::Usage(format!(
                "{origin} is not an https:// origin; tls is only opened to https://"
            )));
        }
        options.client_config()?;
        Ok(Self {
            origin,
            route: Route::Tls(options),
        })
    }

    /// Returns the canonical origin requests are signed for.
    pub fn origin(&self) -> &CanonicalOrigin {
        &self.origin
    }

    /// Returns how requests are sent.
    pub fn transport(&self) -> GateTransport<'_> {
        match &self.route {
            Route::Loopback(address) => GateTransport::Loopback(address),
            Route::Tls(options) => GateTransport::Tls(options),
        }
    }

    /// Returns the loopback address requests are sent to.
    ///
    /// Prefer [`transport`](Self::transport), which covers both transports.
    ///
    /// # Panics
    ///
    /// On a target built by [`over_tls`](Self::over_tls), which has no
    /// loopback address. A target from [`new`](Self::new) never panics.
    pub fn connect(&self) -> &LoopbackUrl {
        match &self.route {
            Route::Loopback(address) => address,
            Route::Tls(_) => panic!(
                "GateTarget::connect called on a tls target for {}; use GateTarget::transport",
                self.origin
            ),
        }
    }

    /// Returns the URL of `path` as dialled, for naming a transport
    /// failure: on the loopback address, or on the canonical origin.
    pub(crate) fn dialled_url(&self, path: &str) -> String {
        match &self.route {
            Route::Loopback(address) => address.join(path),
            Route::Tls(_) => self.origin.url(path),
        }
    }
}

/// A `--connect <host:port>` value: a loopback literal and an explicit
/// port.
///
/// The host follows the rules of [`LoopbackUrl`]: a canonical IPv4 address
/// in `127.0.0.0/8`, `[::1]` or `localhost`.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::ConnectAddress;
///
/// assert!("127.0.0.1:7461".parse::<ConnectAddress>().is_ok());
/// assert!("[::1]:7461".parse::<ConnectAddress>().is_ok());
/// assert!("127.0.0.1".parse::<ConnectAddress>().is_err());
/// assert!("192.0.2.1:7461".parse::<ConnectAddress>().is_err());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectAddress(LoopbackUrl);

impl ConnectAddress {
    /// Returns `<host>:<port>`.
    pub fn authority(&self) -> String {
        self.0.authority()
    }
}

impl fmt::Display for ConnectAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.authority())
    }
}

impl FromStr for ConnectAddress {
    type Err = ParseConnectError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.contains('/') {
            return Err(ParseConnectError);
        }
        let url: LoopbackUrl = format!("http://{text}")
            .parse()
            .map_err(|_| ParseConnectError)?;
        // Equal only when the port was written and the host is canonical.
        if url.authority() != text {
            return Err(ParseConnectError);
        }
        Ok(Self(url))
    }
}

/// A `--connect` value was not `<loopback host>:<port>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "connect address must be <host>:<port> with a host in 127.0.0.0/8 (such as 127.0.0.1), [::1] or localhost"
)]
#[non_exhaustive]
pub struct ParseConnectError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_keep_one_spelling() {
        for (text, canonical, authority) in [
            ("https://a.example", "https://a.example", "a.example"),
            ("https://a.example/", "https://a.example", "a.example"),
            (
                "https://a.example:8443",
                "https://a.example:8443",
                "a.example:8443",
            ),
            (
                "http://127.0.0.1:7461",
                "http://127.0.0.1:7461",
                "127.0.0.1:7461",
            ),
            ("https://[::1]:9", "https://[::1]:9", "[::1]:9"),
        ] {
            let origin: CanonicalOrigin = text.parse().expect(text);
            assert_eq!(origin.as_str(), canonical, "{text}");
            assert_eq!(origin.authority(), authority, "{text}");
        }
        for bad in [
            "ftp://a.example",
            "https://A.example",
            "https://a.example:443",
            "http://a.example:80",
            "https://a.example:0",
            "https://a.example:08443",
            "https://a.example/x",
            "https://a.example?x",
            "https://u@a.example",
            "https://[0:0::1]",
            "https://a..example",
            "https://",
        ] {
            assert!(bad.parse::<CanonicalOrigin>().is_err(), "{bad}");
        }
    }

    #[test]
    fn https_without_connect_is_refused_and_http_needs_loopback() {
        let https: CanonicalOrigin = "https://a.example".parse().expect("origin");
        let err = GateTarget::new(https, None).expect_err("refused");
        assert!(err.to_string().contains("--connect <host:port>"), "{err}");
        let far: CanonicalOrigin = "http://a.example:7461".parse().expect("origin");
        assert!(GateTarget::new(far, None).is_err());
        let near: CanonicalOrigin = "http://localhost:7461".parse().expect("origin");
        let target = GateTarget::new(near, None).expect("loopback");
        assert_eq!(target.connect().connect_host(), "127.0.0.1");
    }

    #[test]
    fn tls_is_opened_to_https_origins_only() {
        let https: CanonicalOrigin = "https://a.example:8443".parse().expect("origin");
        let target = GateTarget::over_tls(https, TlsOptions::new()).expect("tls target");
        assert_eq!(target.transport(), GateTransport::Tls(&TlsOptions::new()));
        assert_eq!(
            target.dialled_url("/pods/"),
            "https://a.example:8443/pods/",
            "a tls target is dialled at the canonical origin"
        );
        for plain in ["http://a.example:7461", "http://127.0.0.1:7461"] {
            let origin: CanonicalOrigin = plain.parse().expect("origin");
            let err = GateTarget::over_tls(origin, TlsOptions::new()).expect_err("refused");
            assert_eq!(err.code(), "usage", "{plain}: {err}");
        }
    }

    #[test]
    fn plain_http_is_never_sent_off_the_machine() {
        // No pairing of origin and connect address yields a loopback
        // transport whose address is not a loopback literal.
        for connect in ["192.0.2.1:7461", "stratum.example:80", "0.0.0.0:7461"] {
            assert!(connect.parse::<ConnectAddress>().is_err(), "{connect}");
        }
        for origin in ["http://192.0.2.1:7461", "http://stratum.example"] {
            let origin: CanonicalOrigin = origin.parse().expect("origin");
            let err = GateTarget::new(origin.clone(), None).expect_err("refused");
            assert!(err.to_string().contains("not a loopback address"), "{err}");
            let local = GateTarget::new(origin, Some("127.0.0.1:7461".parse().expect("connect")))
                .expect("loopback connect");
            assert!(matches!(local.transport(), GateTransport::Loopback(_)));
        }
    }

    #[test]
    fn a_root_file_that_cannot_be_used_is_refused_when_the_target_is_built() {
        let https: CanonicalOrigin = "https://a.example".parse().expect("origin");
        let options = TlsOptions::new().with_ca_file("/nonexistent/roots.pem".into());
        let err = GateTarget::over_tls(https, options).expect_err("refused");
        assert_eq!(err.code(), "usage", "{err}");
    }
}
