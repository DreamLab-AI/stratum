//! Cases G27 to G29 and G62 of `docs/expectations/step-4c-gateway.md`: an
//! `https` upstream is verified against `ca_file`, under the daemon's own
//! rules a `remote` route never connects to an address that is not public,
//! and the hybrid key exchange group is preferred.
//!
//! The certificates are made with `openssl`; without it the test says
//! `skipped` and passes.

mod common;

use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use common::{
    chat, config_text, member, openai_answer, post, route, scratch, socket, start, try_start,
    write_consent, Canned, Fake, Now, ALICE,
};
use rustls::crypto::{aws_lc_rs, CryptoProvider};
use rustls::NamedGroup;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use stratum_gateway::{Config, Gateway};

fn openssl(args: &[&str]) -> bool {
    Command::new("openssl")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Makes `<dir>/<name>.pem` and `<dir>/<name>.key`, a certificate authority.
fn authority(dir: &Path, name: &str) -> bool {
    let at = |ext: &str| dir.join(format!("{name}.{ext}")).display().to_string();
    openssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-days",
        "1",
        "-subj",
        &format!("/CN=stratum-test-{name}"),
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-keyout",
        &at("key"),
        "-out",
        &at("pem"),
    ])
}

/// Makes `<dir>/srv.pem` and `<dir>/srv.key` for `localhost`, signed by
/// the authority `ca`.
fn server(dir: &Path, ca: &str) -> bool {
    let at = |name: &str| dir.join(name).display().to_string();
    std::fs::write(
        dir.join("ext.cnf"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\n",
    )
    .expect("extensions");
    openssl(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-subj",
        "/CN=localhost",
        "-keyout",
        &at("srv.key"),
        "-out",
        &at("srv.csr"),
    ]) && openssl(&[
        "x509",
        "-req",
        "-in",
        &at("srv.csr"),
        "-CA",
        &at(&format!("{ca}.pem")),
        "-CAkey",
        &at(&format!("{ca}.key")),
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        &at("ext.cnf"),
        "-out",
        &at("srv.pem"),
    ])
}

fn acceptor(dir: &Path) -> tokio_rustls::TlsAcceptor {
    acceptor_with(dir, aws_lc_rs::default_provider())
}

fn acceptor_with(dir: &Path, provider: CryptoProvider) -> tokio_rustls::TlsAcceptor {
    let certificates: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(dir.join("srv.pem"))
            .expect("the certificate file")
            .collect::<Result<_, _>>()
            .expect("certificates");
    let key = PrivateKeyDer::from_pem_file(dir.join("srv.key")).expect("the key");
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .expect("a server configuration");
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

const CHAT: &str = "/v1/chat/completions";

#[tokio::test]
async fn g27_g28_https_is_verified_against_ca_file_and_a_remote_route_stays_public() {
    let Some(certs) = certificates() else { return };
    let fake = Fake::start_tls(
        |_| Canned::json(200, &openai_answer(2, 3)),
        acceptor(certs.path()),
    )
    .await;
    let port = fake.addr.port();
    let body = format!(
        "{}{}",
        route(
            "house",
            "openai",
            "local",
            &format!("https://localhost:{port}/v1"),
            "models = [\"house-model\"]"
        ),
        member(ALICE, &["house"], "")
    );
    let now = Now::noon();

    // The authority that signed the upstream's certificate.
    let trusting = scratch();
    std::fs::copy(
        certs.path().join("trusted.pem"),
        trusting.path().join("ca.pem"),
    )
    .expect("copy");
    let gateway = start(trusting.path(), &body, &now);
    let got = post(&socket(trusting.path(), ALICE), CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.json(), openai_answer(2, 3));
    assert_eq!(fake.count(), 1, "the request arrived over TLS");
    assert_eq!(fake.seen()[0].headers["host"], format!("localhost:{port}"));
    gateway.shutdown().await;

    // Another authority: the handshake is refused and nothing is sent.
    let doubting = scratch();
    std::fs::copy(
        certs.path().join("stranger.pem"),
        doubting.path().join("ca.pem"),
    )
    .expect("copy");
    let gateway = start(doubting.path(), &body, &now);
    let got = post(&socket(doubting.path(), ALICE), CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(got.code(), "upstream_unreachable");
    assert!(got.text().contains("TLS certificate"), "{}", got.text());
    assert_eq!(fake.count(), 1, "the upstream received no request");
    gateway.shutdown().await;

    // A name the certificate does not cover.
    let misnamed = scratch();
    std::fs::copy(
        certs.path().join("trusted.pem"),
        misnamed.path().join("ca.pem"),
    )
    .expect("copy");
    let by_address = body.replace("https://localhost:", "https://127.0.0.2:");
    let gateway = start(misnamed.path(), &by_address, &now);
    let got = post(&socket(misnamed.path(), ALICE), CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert_eq!(fake.count(), 1, "the upstream received no request");
    gateway.shutdown().await;

    // A ca_file with no certificate stops the gateway before it listens.
    let empty = scratch();
    std::fs::write(empty.path().join("ca.pem"), "").expect("an empty file");
    let refused = try_start(empty.path(), &body, &now).expect_err("no authority");
    assert!(refused.to_string().contains("ca_file"), "{refused}");
    assert!(
        !socket(empty.path(), ALICE).exists(),
        "nothing is left listening"
    );
}

/// The certificates of one run: an authority the stand-in's certificate
/// chains to, and one it does not. `None` without `openssl`.
fn certificates() -> Option<tempfile::TempDir> {
    let certs = scratch();
    if authority(certs.path(), "trusted")
        && authority(certs.path(), "stranger")
        && server(certs.path(), "trusted")
    {
        Some(certs)
    } else {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: openssl is not available to make test certificates"
        );
        None
    }
}

#[tokio::test]
async fn g28_under_the_daemons_rules_a_remote_route_is_refused_a_loopback_address() {
    let Some(certs) = certificates() else { return };
    let fake = Fake::start_tls(
        |_| Canned::json(200, &openai_answer(2, 3)),
        acceptor(certs.path()),
    )
    .await;
    let port = fake.addr.port();
    // The daemon's own rules: a remote route, consented, whose name
    // resolves to this machine, is refused by its address.
    let strict = scratch();
    std::fs::copy(
        certs.path().join("trusted.pem"),
        strict.path().join("ca.pem"),
    )
    .expect("copy");
    write_consent(
        strict.path(),
        &[(ALICE, "provider", "internal", "localhost")],
    );
    let remote = format!(
        "{}{}",
        route(
            "provider",
            "openai",
            "remote",
            &format!("https://localhost:{port}/v1"),
            "models = [\"remote-model\"]"
        ),
        member(ALICE, &["provider"], "")
    );
    let config = Config::parse(&config_text(strict.path(), &remote)).expect("valid");
    let gateway = Gateway::start(config).expect("starts");
    let got = post(&socket(strict.path(), ALICE), CHAT, &chat("remote-model")).await;
    assert_eq!(got.status, 502, "{}", got.text());
    assert!(
        got.text()
            .contains("no address of the kind the route declares"),
        "{}",
        got.text()
    );
    assert_eq!(fake.count(), 0, "the upstream received no request");
    gateway.shutdown().await;
}

/// One request through the gateway to an upstream offering `groups`; returns
/// the group the upstream negotiated.
async fn negotiated_with(
    certs: &Path,
    groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>,
) -> Vec<NamedGroup> {
    let provider = CryptoProvider {
        kx_groups: groups,
        ..aws_lc_rs::default_provider()
    };
    let fake = Fake::start_tls(
        |_| Canned::json(200, &openai_answer(2, 3)),
        acceptor_with(certs, provider),
    )
    .await;
    let dir = scratch();
    std::fs::copy(certs.join("trusted.pem"), dir.path().join("ca.pem")).expect("copy");
    let body = format!(
        "{}{}",
        route(
            "house",
            "openai",
            "local",
            &format!("https://localhost:{}/v1", fake.addr.port()),
            "models = [\"house-model\"]"
        ),
        member(ALICE, &["house"], "")
    );
    let gateway = start(dir.path(), &body, &Now::noon());
    let got = post(&socket(dir.path(), ALICE), CHAT, &chat("house-model")).await;
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(fake.count(), 1, "the request arrived");
    gateway.shutdown().await;
    fake.groups()
}

#[tokio::test]
async fn g62_an_upstream_with_the_hybrid_group_gets_it_and_one_without_still_connects() {
    use aws_lc_rs::kx_group::{SECP256R1, SECP384R1, X25519, X25519MLKEM768};
    let Some(certs) = certificates() else { return };
    assert_eq!(
        negotiated_with(certs.path(), vec![X25519, SECP256R1, X25519MLKEM768]).await,
        [NamedGroup::X25519MLKEM768],
        "the client's preference decides, though the upstream lists the group last"
    );
    for (classical, name) in [
        (X25519, NamedGroup::X25519),
        (SECP256R1, NamedGroup::secp256r1),
        (SECP384R1, NamedGroup::secp384r1),
    ] {
        assert_eq!(
            negotiated_with(certs.path(), vec![classical]).await,
            [name],
            "an upstream with only a classical group is still served"
        );
    }
}
