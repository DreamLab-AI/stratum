//! TLS 1.3 configuration using `rustls` with `aws-lc-rs` (preferring
//! `X25519MLKEM768` per ADR D14).

use std::path::Path;
use std::sync::Arc;

use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};

/// Errors building a TLS 1.3 client or server configuration.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlsError {
    /// Failed to read a PEM certificate or key file.
    #[error("failed to read TLS PEM file: {0}")]
    Pem(String),
    /// The CA bundle contained no valid certificates.
    #[error("TLS CA bundle contained no certificates")]
    EmptyCaBundle,
    /// `rustls` rejected the TLS configuration.
    #[error("TLS configuration error: {0}")]
    Rustls(#[from] rustls::Error),
}

/// Negotiated TLS parameters observed on an established connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeInfo {
    /// Negotiated TLS protocol version (expected `"TLSv1_3"`).
    pub protocol: String,
    /// Negotiated key exchange group (expected `"X25519MLKEM768"` when both
    /// peers support it).
    pub kx_group: String,
}

impl HandshakeInfo {
    /// Extracts the negotiated protocol and key exchange group from a `rustls`
    /// client connection.
    pub fn from_client(conn: &rustls::ClientConnection) -> Self {
        let protocol = conn
            .protocol_version()
            .map_or_else(|| "unknown".to_owned(), |v| format!("{v:?}"));
        let kx_group = conn
            .negotiated_key_exchange_group()
            .map_or_else(|| "unknown".to_owned(), |g| format!("{:?}", g.name()));
        Self { protocol, kx_group }
    }

    /// Extracts the negotiated protocol and key exchange group from a `rustls`
    /// server connection.
    pub fn from_server(conn: &rustls::ServerConnection) -> Self {
        let protocol = conn
            .protocol_version()
            .map_or_else(|| "unknown".to_owned(), |v| format!("{v:?}"));
        let kx_group = conn
            .negotiated_key_exchange_group()
            .map_or_else(|| "unknown".to_owned(), |g| format!("{:?}", g.name()));
        Self { protocol, kx_group }
    }
}

/// Builds a `rustls` `aws-lc-rs` crypto provider with `X25519MLKEM768` as the
/// top preferred key exchange group.
fn pq_preferred_provider() -> Arc<rustls::crypto::CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    let mut groups = Vec::with_capacity(provider.kx_groups.len() + 1);
    groups.push(aws_lc_rs::kx_group::X25519MLKEM768);
    for group in provider.kx_groups {
        if group.name() != aws_lc_rs::kx_group::X25519MLKEM768.name() {
            groups.push(group);
        }
    }
    provider.kx_groups = groups;
    Arc::new(provider)
}

/// Builds a TLS 1.3-only [`ClientConfig`] trusting the CA certificate(s) in
/// `ca_pem_path` and preferring `X25519MLKEM768`.
///
/// # Errors
///
/// Returns [`TlsError`] if the CA file cannot be read, contains no
/// certificates, or `rustls` rejects the configuration.
pub fn client_config(ca_pem_path: &Path) -> Result<Arc<ClientConfig>, TlsError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(ca_pem_path)
        .map_err(|err| TlsError::Pem(err.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| TlsError::Pem(err.to_string()))?;
    if certs.is_empty() {
        return Err(TlsError::EmptyCaBundle);
    }
    let mut roots = RootCertStore::empty();
    let (added, _) = roots.add_parsable_certificates(certs);
    if added == 0 {
        return Err(TlsError::EmptyCaBundle);
    }
    let config = ClientConfig::builder_with_provider(pq_preferred_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Builds a TLS 1.3-only [`ServerConfig`] using the certificate chain and
/// private key at `cert_pem_path` / `key_pem_path` and preferring
/// `X25519MLKEM768`.
///
/// # Errors
///
/// Returns [`TlsError`] if either PEM file cannot be read or `rustls` rejects
/// the certificate/key pair.
pub fn server_config(
    cert_pem_path: &Path,
    key_pem_path: &Path,
) -> Result<Arc<ServerConfig>, TlsError> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_pem_path)
        .map_err(|err| TlsError::Pem(err.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| TlsError::Pem(err.to_string()))?;
    if certs.is_empty() {
        return Err(TlsError::Pem("certificate chain is empty".to_owned()));
    }
    let key =
        PrivateKeyDer::from_pem_file(key_pem_path).map_err(|err| TlsError::Pem(err.to_string()))?;
    let config = ServerConfig::builder_with_provider(pq_preferred_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(Arc::new(config))
}
