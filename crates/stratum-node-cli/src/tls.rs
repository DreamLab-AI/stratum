//! The TLS transport to a node's public origin: TLS 1.3 only, `rustls` with
//! the `aws-lc-rs` provider, preferring the hybrid `X25519MLKEM768` key
//! exchange (ADR D14), certificates always verified.

use std::fmt;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;
use rustls::crypto::aws_lc_rs;
use rustls::crypto::CryptoProvider;
use rustls::{
    AlertDescription, CertificateError, ClientConfig, ClientConnection, RootCertStore, StreamOwned,
};
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, LazyBuffers, NextTimeout, Transport, TransportAdapter,
};

use crate::error::CliError;
use crate::origin::CanonicalOrigin;
use crate::output::sanitize;

/// The largest `--ca-file` read. A whole system bundle is under 1 MiB.
const MAX_CA_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The permission bits a `--ca-file` must not have: write for its group or
/// for others. Whoever can write the file chooses which servers are believed.
const CA_FILE_FORBIDDEN_MODE: u32 = 0o022;

/// The only application protocol offered: the gate speaks HTTP/1.1, and the
/// terminal stream needs its `Upgrade`.
const ALPN_HTTP_1_1: &[u8] = b"http/1.1";

/// What the client does about the hybrid post-quantum key exchange group
/// `X25519MLKEM768`.
///
/// TLS 1.3 authenticates the choice of group, so a network attacker cannot
/// move a session to a weaker group; only the server that holds the
/// certificate decides what it offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum KeyExchange {
    /// Offer the hybrid group first and accept a classical group when the
    /// server offers nothing else. The default, as ADR D14 words it.
    #[default]
    PreferHybrid,
    /// Offer the hybrid group alone: a server without it is refused during
    /// the handshake, before any request is sent.
    RequireHybrid,
}

/// How the client opens TLS to an `https://` origin.
///
/// Every session is TLS 1.3 and every certificate is verified against a
/// root set and the origin's host name; there is deliberately no way to
/// turn either off. The two things that can be chosen are the root set and
/// the [`KeyExchange`] policy.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{KeyExchange, TlsOptions};
///
/// let options = TlsOptions::new();
/// assert_eq!(options.key_exchange(), KeyExchange::PreferHybrid);
/// assert!(options.ca_file().is_none());
///
/// let strict = TlsOptions::new().with_key_exchange(KeyExchange::RequireHybrid);
/// assert_eq!(strict.key_exchange(), KeyExchange::RequireHybrid);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TlsOptions {
    ca_file: Option<PathBuf>,
    key_exchange: KeyExchange,
}

impl TlsOptions {
    /// Returns the defaults: the compiled-in Mozilla roots (`webpki-roots`)
    /// and [`KeyExchange::PreferHybrid`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Trusts the certificates in the PEM file `path` *instead of* the
    /// compiled-in roots, for a private deployment whose origin is signed
    /// by its own authority. The file is read when a target is built.
    #[must_use]
    pub fn with_ca_file(mut self, path: PathBuf) -> Self {
        self.ca_file = Some(path);
        self
    }

    /// Sets the key exchange policy.
    #[must_use]
    pub fn with_key_exchange(mut self, key_exchange: KeyExchange) -> Self {
        self.key_exchange = key_exchange;
        self
    }

    /// Returns the file whose certificates replace the compiled-in roots.
    pub fn ca_file(&self) -> Option<&Path> {
        self.ca_file.as_deref()
    }

    /// Returns the key exchange policy.
    pub fn key_exchange(&self) -> KeyExchange {
        self.key_exchange
    }

    /// Builds the `rustls` configuration these options describe.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] when the root file cannot be used, and
    /// [`CliError::Local`] when `rustls` refuses the configuration.
    pub(crate) fn client_config(&self) -> Result<Arc<ClientConfig>, CliError> {
        let roots = match &self.ca_file {
            Some(path) => roots_from_file(path)?,
            None => RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            },
        };
        let mut config = ClientConfig::builder_with_provider(provider(self.key_exchange))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|err| CliError::Local(format!("building the tls configuration: {err}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![ALPN_HTTP_1_1.to_vec()];
        Ok(Arc::new(config))
    }
}

/// Returns the `aws-lc-rs` provider with its TLS 1.3 cipher suites only and
/// the key exchange groups `key_exchange` allows, hybrid first.
fn provider(key_exchange: KeyExchange) -> Arc<CryptoProvider> {
    let hybrid = aws_lc_rs::kx_group::X25519MLKEM768;
    let mut provider = aws_lc_rs::default_provider();
    provider
        .cipher_suites
        .retain(|suite| suite.tls13().is_some());
    let classical = match key_exchange {
        KeyExchange::PreferHybrid => std::mem::take(&mut provider.kx_groups),
        KeyExchange::RequireHybrid => Vec::new(),
    };
    provider.kx_groups = std::iter::once(hybrid)
        .chain(
            classical
                .into_iter()
                .filter(|group| group.name() != hybrid.name()),
        )
        .collect();
    Arc::new(provider)
}

/// Whether a root file owned by `owner` may be believed by a client
/// running as `effective`: it must belong to that user or to root. Anyone
/// who owns the file can rewrite it whatever its mode says today.
fn owner_is_trusted(owner: u32, effective: u32) -> bool {
    owner == effective || owner == 0
}

/// Reads the roots in the PEM file `path`.
///
/// The file is opened once, with `O_NOFOLLOW` (a symbolic link in the last
/// component is refused) and `O_NONBLOCK` (a FIFO or device returns at once
/// instead of waiting for a writer). Its type, owner and mode are then
/// checked on the open descriptor, so nothing can be swapped in between a
/// check and the open.
fn roots_from_file(path: &Path) -> Result<RootCertStore, CliError> {
    let shown = sanitize(&path.display().to_string());
    let refuse = |reason: String| CliError::Usage(format!("--ca-file {shown}: {reason}"));
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let descriptor = rustix::fs::open(path, flags, Mode::empty()).map_err(|errno| {
        if errno == Errno::LOOP {
            refuse("is a symbolic link; name the file it points to".to_owned())
        } else {
            refuse(io::Error::from(errno).kind().to_string())
        }
    })?;
    let mut file = File::from(descriptor);
    let metadata = file
        .metadata()
        .map_err(|err| refuse(err.kind().to_string()))?;
    if !metadata.is_file() {
        return Err(refuse("is not a regular file".to_owned()));
    }
    if !owner_is_trusted(metadata.uid(), geteuid().as_raw()) {
        return Err(refuse(format!(
            "is owned by another user (uid {}); it must belong to you or to root, because its \
             owner chooses which servers are trusted",
            metadata.uid()
        )));
    }
    if metadata.mode() & CA_FILE_FORBIDDEN_MODE != 0 {
        return Err(refuse(
            "its group or others may write it; whoever can write it chooses which servers are \
             trusted (chmod go-w)"
                .to_owned(),
        ));
    }
    if metadata.len() > MAX_CA_FILE_BYTES {
        return Err(refuse(format!("is larger than {MAX_CA_FILE_BYTES} bytes")));
    }
    let mut pem = Vec::new();
    io::Read::by_ref(&mut file)
        .take(MAX_CA_FILE_BYTES)
        .read_to_end(&mut pem)
        .map_err(|err| refuse(err.kind().to_string()))?;
    let certificates: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|err| refuse(format!("is not PEM certificates: {err}")))?;
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certificates);
    if added == 0 {
        return Err(refuse("holds no usable certificate".to_owned()));
    }
    Ok(roots)
}

/// Returns the name the server's certificate must be valid for: the
/// origin's host, without the brackets of an IPv6 literal.
fn server_name(host: &str) -> Result<ServerName<'static>, rustls::Error> {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    ServerName::try_from(bare.to_owned())
        .map_err(|_| rustls::Error::General("the origin's host is not a valid tls name".to_owned()))
}

/// Checks what a finished handshake negotiated against the policy.
///
/// With [`KeyExchange::RequireHybrid`] the client offered nothing else, so
/// this cannot fail unless `rustls` changes underneath; it is checked all
/// the same, because the answer is the point of the mode.
fn check_negotiated(
    connection: &ClientConnection,
    key_exchange: KeyExchange,
) -> Result<(), rustls::Error> {
    if connection.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err(rustls::Error::General(
            "the session is not tls 1.3".to_owned(),
        ));
    }
    let hybrid = aws_lc_rs::kx_group::X25519MLKEM768.name();
    let negotiated = connection
        .negotiated_key_exchange_group()
        .map(rustls::crypto::SupportedKxGroup::name);
    if key_exchange == KeyExchange::RequireHybrid && negotiated != Some(hybrid) {
        return Err(rustls::Error::General(
            "the session did not negotiate X25519MLKEM768".to_owned(),
        ));
    }
    Ok(())
}

/// Wraps a `rustls` failure so it travels through an [`io::Error`] and
/// [`failure_of`] finds it again.
fn as_io(err: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, err)
}

/// Returns the reason a transport error is a TLS failure, in words for the
/// operator, or `None` when it is not one.
pub(crate) fn failure_of(err: &io::Error) -> Option<String> {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .map(describe)
}

/// Says why a handshake failed. Nothing here is secret: the text names the
/// kind of failure and, for a certificate, `rustls`'s reason.
fn describe(err: &rustls::Error) -> String {
    let reason = match err {
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            "the server's certificate does not chain to a trusted root".to_owned()
        }
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
        ) => "the server's certificate is for another name".to_owned(),
        rustls::Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => "the server's certificate has expired".to_owned(),
        rustls::Error::InvalidCertificate(other) => {
            format!("the server's certificate was refused ({other:?})")
        }
        rustls::Error::AlertReceived(AlertDescription::ProtocolVersion)
        | rustls::Error::PeerIncompatible(_) => {
            "no shared protocol version or parameters; this client speaks tls 1.3 only".to_owned()
        }
        rustls::Error::AlertReceived(AlertDescription::HandshakeFailure) => {
            "the server refused the handshake: no shared key exchange group or cipher suite \
             (with --require-hybrid the server must offer X25519MLKEM768)"
                .to_owned()
        }
        rustls::Error::General(text) => text.clone(),
        other => other.to_string(),
    };
    format!("tls: {}", sanitize(&reason))
}

/// The error a [`TimedSocket`] returns once its deadline has passed.
fn deadline_passed() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the connection was not set up within the time allowed",
    )
}

/// A TCP socket the client owns, with an optional wall-clock deadline.
///
/// While a deadline is set, every read and write is given only the time
/// left until it, and fails with [`io::ErrorKind::TimedOut`] after it. A
/// per-read timeout alone would let a peer that sends one byte at a time
/// hold the client for as long as it likes; the deadline is here, under
/// TLS, because `rustls` makes many socket reads for one of its own.
#[derive(Debug)]
pub(crate) struct TimedSocket {
    tcp: TcpStream,
    deadline: Option<Instant>,
}

impl TimedSocket {
    /// Wraps a blocking socket whose every read and write must finish by
    /// `deadline`.
    pub(crate) fn new(tcp: TcpStream, deadline: Instant) -> Self {
        Self {
            tcp,
            deadline: Some(deadline),
        }
    }

    /// Returns the socket, for `poll` and for socket options.
    pub(crate) fn tcp(&self) -> &TcpStream {
        &self.tcp
    }

    /// Removes the deadline and the socket's timeouts: the connection is
    /// set up and lives as long as the session does.
    pub(crate) fn clear_deadline(&mut self) {
        self.deadline = None;
        let _ = self.tcp.set_read_timeout(None);
        let _ = self.tcp.set_write_timeout(None);
    }

    /// Gives the next read or write the time left until the deadline.
    fn arm(&self) -> io::Result<()> {
        let Some(deadline) = self.deadline else {
            return Ok(());
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(deadline_passed());
        }
        self.tcp.set_read_timeout(Some(left))?;
        self.tcp.set_write_timeout(Some(left))
    }

    /// Names a socket timeout as the deadline it stands for. Under a
    /// deadline the socket is blocking, so "would block" is the timeout.
    fn timed<T>(&self, result: io::Result<T>) -> io::Result<T> {
        match result {
            Err(err)
                if self.deadline.is_some()
                    && matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
            {
                Err(deadline_passed())
            }
            other => other,
        }
    }
}

impl io::Read for TimedSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.arm()?;
        let result = self.tcp.read(buf);
        self.timed(result)
    }
}

impl io::Write for TimedSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.arm()?;
        let result = self.tcp.write(buf);
        self.timed(result)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

/// A TLS session over a TCP socket the client owns, for the terminal
/// stream.
pub(crate) type TlsStream = StreamOwned<ClientConnection, TimedSocket>;

/// Connects to `origin`'s host and port and completes a TLS handshake under
/// `options`, all of it by `deadline`, allowing at most `connect_timeout`
/// per address. The returned stream keeps the deadline until
/// [`TimedSocket::clear_deadline`]. Looking the host up is the system
/// resolver's and is not bounded here.
///
/// # Errors
///
/// [`CliError::Unreachable`] naming the origin when no address answers,
/// the handshake fails or the deadline passes; the errors of
/// [`TlsOptions::client_config`].
pub(crate) fn connect(
    origin: &CanonicalOrigin,
    options: &TlsOptions,
    connect_timeout: Duration,
    deadline: Instant,
) -> Result<TlsStream, CliError> {
    let unreachable = |message: String| CliError::Unreachable {
        url: origin.as_str(),
        message,
    };
    let config = options.client_config()?;
    let name = server_name(origin.host()).map_err(|err| unreachable(describe(&err)))?;
    let bare = origin.host().trim_start_matches('[').trim_end_matches(']');
    let addresses = (bare, origin.port())
        .to_socket_addrs()
        .map_err(|_| unreachable("host not found".to_owned()))?;
    let mut last = "host not found".to_owned();
    let mut socket = None;
    for address in addresses {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            last = io::ErrorKind::TimedOut.to_string();
            break;
        }
        match TcpStream::connect_timeout(&address, connect_timeout.min(left)) {
            Ok(stream) => {
                socket = Some(stream);
                break;
            }
            Err(err) => last = err.kind().to_string(),
        }
    }
    let socket = socket.ok_or_else(|| unreachable(last))?;
    let _ = socket.set_nodelay(true);
    let mut socket = TimedSocket::new(socket, deadline);
    let mut connection =
        ClientConnection::new(config, name).map_err(|err| unreachable(describe(&err)))?;
    while connection.is_handshaking() {
        connection.complete_io(&mut socket).map_err(|err| {
            unreachable(failure_of(&err).unwrap_or_else(|| err.kind().to_string()))
        })?;
    }
    check_negotiated(&connection, options.key_exchange())
        .map_err(|err| unreachable(describe(&err)))?;
    Ok(StreamOwned::new(connection, socket))
}

/// The last link of the client's `ureq` connector chain for an `https://`
/// origin: wraps the TCP transport in TLS, and refuses to pass a request on
/// in clear text.
pub(crate) struct Connector {
    config: Arc<ClientConfig>,
    key_exchange: KeyExchange,
}

impl Connector {
    /// Builds the connector for `options`.
    ///
    /// # Errors
    ///
    /// The errors of [`TlsOptions::client_config`].
    pub(crate) fn new(options: &TlsOptions) -> Result<Self, CliError> {
        Ok(Self {
            config: options.client_config()?,
            key_exchange: options.key_exchange(),
        })
    }
}

impl fmt::Debug for Connector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connector")
            .field("key_exchange", &self.key_exchange)
            .finish_non_exhaustive()
    }
}

impl<In: Transport> ureq::unversioned::transport::Connector<In> for Connector {
    type Out = TlsTransport;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        // An agent with this connector serves one https:// origin. Anything
        // else is a mistake in the client, and must not go out in clear.
        if !details.needs_tls() {
            return Err(io::Error::other("refusing a request that is not https").into());
        }
        let transport = chained.ok_or_else(|| io::Error::other("no connection to wrap in tls"))?;
        let host = details
            .uri
            .authority()
            .map(ureq::http::uri::Authority::host)
            .ok_or_else(|| io::Error::other("the request has no host"))?;
        let name = server_name(host).map_err(as_io)?;
        let mut connection =
            ClientConnection::new(Arc::clone(&self.config), name).map_err(as_io)?;
        let mut socket =
            TransportAdapter::new(transport.boxed(), Arc::clone(&details.current_time));
        socket.set_timeout(details.timeout);
        while connection.is_handshaking() {
            connection.complete_io(&mut socket)?;
        }
        check_negotiated(&connection, self.key_exchange).map_err(as_io)?;
        Ok(Some(TlsTransport {
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
            stream: StreamOwned::new(connection, socket),
        }))
    }
}

/// A `ureq` transport carried in a TLS session.
pub(crate) struct TlsTransport {
    buffers: LazyBuffers,
    stream: StreamOwned<ClientConnection, TransportAdapter>,
}

impl fmt::Debug for TlsTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsTransport").finish_non_exhaustive()
    }
}

impl Transport for TlsTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let output = &self.buffers.output()[..amount];
        self.stream.write_all(output)?;
        self.stream.flush()?;
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        self.stream.get_mut().set_timeout(timeout);
        let input = self.buffers.input_append_buf();
        let amount = self.stream.read(input)?;
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        self.stream.get_mut().get_mut().is_open()
    }

    fn is_tls(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group_names(key_exchange: KeyExchange) -> Vec<String> {
        provider(key_exchange)
            .kx_groups
            .iter()
            .map(|group| format!("{:?}", group.name()))
            .collect()
    }

    #[test]
    fn hybrid_is_offered_first_and_alone_when_required() {
        let preferred = group_names(KeyExchange::PreferHybrid);
        assert_eq!(preferred[0], "X25519MLKEM768", "{preferred:?}");
        assert!(
            preferred.len() > 1,
            "classical groups remain: {preferred:?}"
        );
        assert_eq!(
            preferred
                .iter()
                .filter(|name| *name == "X25519MLKEM768")
                .count(),
            1,
            "the hybrid group is listed once: {preferred:?}"
        );
        assert_eq!(
            group_names(KeyExchange::RequireHybrid),
            ["X25519MLKEM768"],
            "strict mode offers nothing else"
        );
    }

    #[test]
    fn only_tls_1_3_and_http_1_1_are_offered() {
        for key_exchange in [KeyExchange::PreferHybrid, KeyExchange::RequireHybrid] {
            let provider = provider(key_exchange);
            assert_ne!(provider.cipher_suites.len(), 0, "no cipher suite is left");
            assert!(
                provider
                    .cipher_suites
                    .iter()
                    .all(|suite| suite.tls13().is_some()),
                "a tls 1.2 cipher suite is configured"
            );
            let config = TlsOptions::new()
                .with_key_exchange(key_exchange)
                .client_config()
                .expect("default configuration");
            assert_eq!(config.alpn_protocols, [ALPN_HTTP_1_1.to_vec()]);
            assert!(config.enable_sni);
        }
    }

    #[test]
    fn a_ca_file_must_be_readable_private_to_its_owner_and_hold_a_certificate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let options = |path: &Path| TlsOptions::new().with_ca_file(path.to_owned());
        let refusal = |path: &Path| {
            options(path)
                .client_config()
                .expect_err("refused")
                .to_string()
        };

        let missing = dir.path().join("missing.pem");
        assert!(
            refusal(&missing).contains("--ca-file"),
            "{}",
            refusal(&missing)
        );

        let empty = dir.path().join("empty.pem");
        std::fs::write(&empty, "").expect("write");
        assert!(refusal(&empty).contains("holds no usable certificate"));

        let garbage = dir.path().join("garbage.pem");
        std::fs::write(&garbage, "not a certificate\n").expect("write");
        assert!(refusal(&garbage).contains("holds no usable certificate"));

        let writable = dir.path().join("writable.pem");
        std::fs::write(&writable, "").expect("write");
        std::fs::set_permissions(
            &writable,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o664),
        )
        .expect("chmod");
        assert!(refusal(&writable).contains("may write it"));

        assert!(refusal(dir.path()).contains("--ca-file"));
    }

    #[test]
    fn a_ca_file_belongs_to_the_user_or_to_root() {
        assert!(owner_is_trusted(1000, 1000));
        assert!(owner_is_trusted(0, 1000), "root's bundle is believed");
        assert!(owner_is_trusted(0, 0));
        assert!(!owner_is_trusted(1001, 1000), "another user's file");
        assert!(!owner_is_trusted(1000, 0), "as root, only root's file");
    }

    #[test]
    fn a_ca_file_that_is_a_fifo_or_a_symbolic_link_is_refused_without_waiting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let refusal = |path: &Path| {
            TlsOptions::new()
                .with_ca_file(path.to_owned())
                .client_config()
                .expect_err("refused")
                .to_string()
        };

        // Nothing ever writes to this FIFO: a blocking open would not return.
        let fifo = dir.path().join("roots.fifo");
        let made = std::process::Command::new("mkfifo")
            .args(["-m", "0600"])
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(made.success(), "mkfifo failed: {made}");
        let started = Instant::now();
        assert!(
            refusal(&fifo).contains("is not a regular file"),
            "{}",
            refusal(&fifo)
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the open waited"
        );

        let real = dir.path().join("real.pem");
        std::fs::write(&real, "").expect("write");
        let link = dir.path().join("link.pem");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert!(
            refusal(&link).contains("symbolic link"),
            "{}",
            refusal(&link)
        );
    }

    /// A listener that accepts one connection and hands it to `serve`.
    fn one_connection(serve: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            if let Ok((socket, _)) = listener.accept() {
                serve(socket);
            }
        });
        port
    }

    fn handshake_refusal(port: u16, allowed: Duration) -> (String, Duration) {
        let origin: CanonicalOrigin = format!("https://127.0.0.1:{port}").parse().expect("origin");
        let started = Instant::now();
        let err = connect(
            &origin,
            &TlsOptions::new(),
            Duration::from_secs(5),
            started + allowed,
        )
        .expect_err("no handshake");
        assert_eq!(err.code(), "unreachable", "{err}");
        (err.to_string(), started.elapsed())
    }

    #[test]
    fn the_handshake_has_one_deadline_however_slowly_the_peer_answers() {
        let allowed = Duration::from_millis(400);

        // A peer that says nothing.
        let silent = one_connection(|socket| {
            std::thread::sleep(Duration::from_secs(5));
            drop(socket);
        });
        let (message, took) = handshake_refusal(silent, allowed);
        assert!(message.contains("timed out"), "{message}");
        assert!(took < Duration::from_secs(3), "took {took:?}");

        // A peer that keeps every single read alive: the head of a 16 KiB
        // handshake record, then one byte every 50 ms. Each read succeeds
        // well inside any per-read timeout; only the deadline ends it.
        let dripping = one_connection(|mut socket| {
            let _ = socket.write_all(&[0x16, 0x03, 0x03, 0x40, 0x00]);
            for _ in 0..100 {
                if socket.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let (message, took) = handshake_refusal(dripping, allowed);
        assert!(message.contains("timed out"), "{message}");
        assert!(took < Duration::from_secs(3), "took {took:?}");
    }

    #[test]
    fn server_names_drop_ipv6_brackets() {
        assert!(matches!(
            server_name("stratum.example"),
            Ok(ServerName::DnsName(_))
        ));
        assert!(matches!(
            server_name("127.0.0.1"),
            Ok(ServerName::IpAddress(_))
        ));
        assert!(matches!(server_name("[::1]"), Ok(ServerName::IpAddress(_))));
        assert!(server_name("not a name").is_err());
    }

    #[test]
    fn failures_are_named_for_the_operator() {
        let unknown = as_io(rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer,
        ));
        assert_eq!(
            failure_of(&unknown).as_deref(),
            Some("tls: the server's certificate does not chain to a trusted root")
        );
        let version = as_io(rustls::Error::AlertReceived(
            AlertDescription::ProtocolVersion,
        ));
        assert!(failure_of(&version)
            .expect("tls failure")
            .contains("tls 1.3 only"));
        assert_eq!(failure_of(&io::Error::other("plain")), None);
    }
}
