//! Connecting to a route's upstream: the address test, TCP, and TLS.
//!
//! A request never chooses where the gateway connects. Each route has one
//! host and port from the configuration; this module resolves it, keeps
//! only addresses of the kind the route declares (public for `remote`, not
//! public for `local`), and opens one HTTP/1.1 connection per request.

use std::io::Read as _;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use rustls::crypto::{aws_lc_rs, CryptoProvider, SupportedKxGroup};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName};
use stratum_egress::is_public_ip;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::config::{open_checked, Config, Follow, Locality, Route};

/// Why the certificate authorities could not be loaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    /// The file could not be read as PEM.
    #[error("ca_file {path}: {reason}")]
    Read {
        /// The configured `ca_file`.
        path: String,
        /// What went wrong.
        reason: String,
    },
    /// The file holds no usable certificate.
    #[error("ca_file {0} holds no usable certificate")]
    Empty(String),
    /// `rustls` refused the configuration.
    #[error("TLS configuration: {0}")]
    Rustls(#[from] rustls::Error),
}

/// Why a request could not be sent. Nothing reached the upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unreachable {
    /// The name did not resolve.
    Resolve,
    /// It resolved, but to no address of the kind the route declares.
    WrongKind,
    /// No address accepted a connection in time.
    Connect,
    /// The TLS handshake failed: the certificate, the name or the protocol.
    Tls,
    /// The HTTP handshake failed.
    Http,
}

impl Unreachable {
    /// Words for the operator's log and the member's error; no address.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Resolve => "the upstream's name did not resolve",
            Self::WrongKind => "the upstream resolved to no address of the kind the route declares",
            Self::Connect => "the upstream did not accept a connection",
            Self::Tls => "the upstream's TLS certificate or handshake was refused",
            Self::Http => "the upstream did not speak HTTP",
        }
    }
}

/// Opens connections to upstreams.
pub(crate) struct Dialer {
    tls: Option<TlsConnector>,
    connect_timeout: Duration,
    loopback_remote: bool,
}

impl std::fmt::Debug for Dialer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dialer")
            .field("tls", &self.tls.is_some())
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

impl Dialer {
    /// Loads the certificate authorities if any route uses `https`.
    pub(crate) fn new(config: &Config) -> Result<Self, TlsError> {
        let tls = if config.routes.iter().any(|route| route.tls) {
            Some(TlsConnector::from(client_config(&config.ca_file)?))
        } else {
            None
        };
        Ok(Self {
            tls,
            connect_timeout: config.limits.connect_timeout(),
            loopback_remote: config.loopback_remote,
        })
    }

    /// Whether `route` may connect to `ip`.
    fn allows(&self, route: &Route, ip: IpAddr) -> bool {
        // An IPv4 address written as IPv6 is judged as the IPv4 address.
        let ip = ip.to_canonical();
        match route.locality {
            Locality::Remote => is_public_ip(ip) || (self.loopback_remote && ip.is_loopback()),
            // Plain HTTP stays on this machine unless the operator accepted
            // it on their own network.
            Locality::Local => {
                !is_public_ip(ip) && (route.tls || route.plaintext_lan || ip.is_loopback())
            }
        }
    }

    /// Connects to `route`'s upstream and returns the sending half of one
    /// HTTP/1.1 connection.
    pub(crate) async fn connect(
        &self,
        route: &Route,
    ) -> Result<SendRequest<Full<Bytes>>, Unreachable> {
        let resolved = tokio::time::timeout(
            self.connect_timeout,
            tokio::net::lookup_host((route.host.as_str(), route.port)),
        )
        .await
        .map_err(|_| Unreachable::Resolve)?
        .map_err(|_| Unreachable::Resolve)?;
        let addresses: Vec<SocketAddr> = resolved
            .filter(|address| self.allows(route, address.ip()))
            .collect();
        if addresses.is_empty() {
            return Err(Unreachable::WrongKind);
        }
        let mut stream = None;
        for address in addresses {
            if let Ok(Ok(connected)) =
                tokio::time::timeout(self.connect_timeout, TcpStream::connect(address)).await
            {
                stream = Some(connected);
                break;
            }
        }
        let stream = stream.ok_or(Unreachable::Connect)?;
        let _ = stream.set_nodelay(true);
        if !route.tls {
            return handshake(stream).await;
        }
        let connector = self.tls.as_ref().ok_or(Unreachable::Tls)?;
        let name = ServerName::try_from(route.host.clone()).map_err(|_| Unreachable::Tls)?;
        let secured = tokio::time::timeout(self.connect_timeout, connector.connect(name, stream))
            .await
            .map_err(|_| Unreachable::Tls)?
            .map_err(|_| Unreachable::Tls)?;
        handshake(secured).await
    }
}

async fn handshake<S>(stream: S) -> Result<SendRequest<Full<Bytes>>, Unreachable>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Unreachable::Http)?;
    // Ends when the response body is dropped or the upstream closes.
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(sender)
}

/// `groups` with the hybrid `X25519MLKEM768` first and the others after it in
/// the order given. The order is the client's preference, and a server
/// without the hybrid group is still served by one of the others (ADR D14).
fn hybrid_first(groups: Vec<&'static dyn SupportedKxGroup>) -> Vec<&'static dyn SupportedKxGroup> {
    let hybrid = aws_lc_rs::kx_group::X25519MLKEM768;
    std::iter::once(hybrid)
        .chain(
            groups
                .into_iter()
                .filter(|group| group.name() != hybrid.name()),
        )
        .collect()
}

/// The `aws-lc-rs` provider, preferring the hybrid key exchange group. The
/// preference is stated here and not left to the library's default order.
fn provider() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = hybrid_first(provider.kx_groups);
    Arc::new(provider)
}

/// A TLS 1.3 client configuration trusting the certificates in `ca_file`,
/// with `rustls` and its `aws-lc-rs` provider, preferring `X25519MLKEM768`
/// and offering HTTP/1.1.
fn client_config(ca_file: &Path) -> Result<Arc<ClientConfig>, TlsError> {
    let shown = ca_file.display().to_string();
    let read = |reason: String| TlsError::Read {
        path: shown.clone(),
        reason,
    };
    // Whoever can write this file chooses which upstreams are believed. A
    // system bundle is often a symlink, so the target is what is checked.
    let mut file = open_checked(ca_file, Follow::Yes, 0o022)
        .map_err(|why| read(why.replace(&shown, "it")))?
        .map_err(|e| read(e.to_string()))?;
    let mut pem = Vec::new();
    file.read_to_end(&mut pem)
        .map_err(|e| read(e.to_string()))?;
    let certificates: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|e| read(e.to_string()))?;
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certificates);
    if added == 0 {
        return Err(TlsError::Empty(shown));
    }
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    use super::*;
    use crate::config::{Api, AuthStyle};

    /// A local route over `https`.
    fn local() -> Route {
        Route {
            name: "r".to_owned(),
            api: Api::Openai,
            locality: Locality::Local,
            data_class: "internal".to_owned(),
            tls: true,
            host: "example.test".to_owned(),
            port: 443,
            path_prefix: String::new(),
            plaintext_lan: false,
            anthropic_beta: std::collections::BTreeSet::new(),
            server_tools: crate::config::ServerTools::Refused,
            key: None,
            auth: AuthStyle::Bearer,
            models: Vec::new(),
            max_output_tokens: 1,
            stream_usage: true,
            max_tokens_field: None,
            tools: Vec::new(),
        }
    }

    /// A local route over plain `http`, not accepted on the network.
    fn plain() -> Route {
        Route {
            tls: false,
            ..local()
        }
    }

    /// A local route over plain `http` with `plaintext_lan = true`.
    fn accepted() -> Route {
        Route {
            plaintext_lan: true,
            ..plain()
        }
    }

    fn remote() -> Route {
        Route {
            locality: Locality::Remote,
            ..local()
        }
    }

    /// The daemon's dialler.
    fn daemon() -> Dialer {
        Dialer {
            tls: None,
            connect_timeout: Duration::from_secs(1),
            loopback_remote: false,
        }
    }

    /// The tests' dialler: a remote route may be a stand-in on loopback.
    fn under_test() -> Dialer {
        Dialer {
            loopback_remote: true,
            ..daemon()
        }
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    const PUBLIC: [&str; 3] = ["1.1.1.1", "140.82.121.4", "2606:4700:4700::1111"];
    const PRIVATE: [&str; 6] = [
        "10.1.2.3",
        "192.168.0.1",
        "172.16.0.9",
        "169.254.169.254",
        "100.64.0.1",
        "fc00::1",
    ];
    const LOOPBACK: [&str; 3] = ["127.0.0.1", "::1", "::ffff:127.0.0.1"];

    #[test]
    fn a_remote_route_connects_only_to_public_addresses() {
        for address in PUBLIC {
            assert!(daemon().allows(&remote(), ip(address)), "{address}");
        }
        for address in PRIVATE.iter().chain(&LOOPBACK) {
            assert!(!daemon().allows(&remote(), ip(address)), "{address}");
        }
        // The tests' switch opens loopback and nothing else.
        assert!(
            under_test().allows(&remote(), ip("127.0.0.1")),
            "loopback for a stand-in"
        );
        for address in PRIVATE {
            assert!(!under_test().allows(&remote(), ip(address)), "{address}");
        }
    }

    #[test]
    fn a_local_route_never_connects_to_a_public_address() {
        for (kind, route) in [("https", local()), ("http", plain()), ("lan", accepted())] {
            for address in PUBLIC {
                assert!(!daemon().allows(&route, ip(address)), "{address} {kind}");
            }
            for address in LOOPBACK {
                assert!(daemon().allows(&route, ip(address)), "{address} {kind}");
            }
        }
    }

    #[test]
    fn plain_http_leaves_this_machine_only_when_the_operator_said_so() {
        for address in PRIVATE {
            assert!(
                !daemon().allows(&plain(), ip(address)),
                "{address}: http, not accepted"
            );
            assert!(
                daemon().allows(&accepted(), ip(address)),
                "{address}: plaintext_lan"
            );
            assert!(daemon().allows(&local(), ip(address)), "{address}: https");
        }
    }

    fn names(groups: &[&dyn SupportedKxGroup]) -> Vec<NamedGroup> {
        groups.iter().map(|group| group.name()).collect()
    }

    #[test]
    fn g62_the_hybrid_group_goes_first_whatever_order_the_library_has() {
        use aws_lc_rs::kx_group::{SECP256R1, X25519, X25519MLKEM768};
        let expected = [
            NamedGroup::X25519MLKEM768,
            NamedGroup::X25519,
            NamedGroup::secp256r1,
        ];
        for given in [
            vec![X25519, SECP256R1, X25519MLKEM768],
            vec![X25519, X25519MLKEM768, SECP256R1],
            vec![X25519MLKEM768, X25519, SECP256R1],
            vec![X25519, SECP256R1],
        ] {
            assert_eq!(names(&hybrid_first(given.clone())), expected, "{given:?}");
        }
    }

    #[test]
    fn g62_the_client_offers_the_hybrid_group_first_and_keeps_the_classical_ones() {
        let ca = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-ca.pem");
        let config = client_config(&ca).expect("a client configuration");
        let offered = names(&config.crypto_provider().kx_groups);
        assert_eq!(offered[0], NamedGroup::X25519MLKEM768, "{offered:?}");
        for group in names(aws_lc_rs::DEFAULT_KX_GROUPS) {
            let times = offered.iter().filter(|name| **name == group).count();
            assert_eq!(times, 1, "{group:?} once in {offered:?}");
        }
    }
}
