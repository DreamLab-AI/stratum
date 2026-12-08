//! The public origin (`docs/expectations/public-origin.md`): tenant
//! commands over TLS 1.3 to an `https://` origin.
//!
//! The origin here is a TLS listener on loopback that forwards plain HTTP
//! to the stand-in gate, as a tunnel connector delivers requests to the
//! real gate's loopback listener. The certificates are made with `openssl`
//! when the tests run; without it each test says it was skipped.

mod gate_support;
mod support;

use std::io::{self, Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use gate_support::StandInGate;
use rustls::crypto::aws_lc_rs;
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};
use rustls::{StreamOwned, SupportedProtocolVersion};
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use stratum_node_cli::exit;
use stratum_node_core::{
    verify_request, ws, DidNostr, ExpectedRequest, MemberState, RequestPolicy, UnixTime,
    ATTACH_TICKET_HEADER,
};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

const HYBRID: &str = "X25519MLKEM768";
const TLS13: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

// ----- certificates ------------------------------------------------------

/// Test certificates in a temporary directory: an authority (`ca`), a
/// server certificate from it for `127.0.0.1` and `localhost` (`srv`), one
/// from it for another name (`misnamed`), and an unrelated authority
/// (`stranger`).
struct Certs {
    dir: tempfile::TempDir,
}

impl Certs {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn text(&self, name: &str) -> String {
        self.path(name).to_str().expect("utf8 path").to_owned()
    }
}

fn openssl(dir: &Path, args: &[&str]) -> bool {
    Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn make_authority(dir: &Path, name: &str) -> bool {
    openssl(
        dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
            "-keyout",
            &format!("{name}.key"),
            "-out",
            &format!("{name}.pem"),
            "-subj",
            &format!("/CN=stratum test {name}"),
            "-days",
            "2",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign",
        ],
    )
}

fn make_server(dir: &Path, name: &str, alt_names: &str) -> bool {
    let extensions = format!(
        "subjectAltName={alt_names}\nbasicConstraints=CA:FALSE\n\
         keyUsage=digitalSignature\nextendedKeyUsage=serverAuth\n"
    );
    std::fs::write(dir.join(format!("{name}.ext")), extensions).is_ok()
        && openssl(
            dir,
            &[
                "req",
                "-newkey",
                "ec",
                "-pkeyopt",
                "ec_paramgen_curve:prime256v1",
                "-nodes",
                "-keyout",
                &format!("{name}.key"),
                "-out",
                &format!("{name}.csr"),
                "-subj",
                "/CN=stratum test origin",
            ],
        )
        && openssl(
            dir,
            &[
                "x509",
                "-req",
                "-in",
                &format!("{name}.csr"),
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-CAcreateserial",
                "-out",
                &format!("{name}.pem"),
                "-days",
                "2",
                "-extfile",
                &format!("{name}.ext"),
            ],
        )
}

/// The certificates, made once. `None`, with a line on standard error,
/// without `openssl`.
fn certs() -> Option<&'static Certs> {
    static CERTS: OnceLock<Option<Certs>> = OnceLock::new();
    CERTS
        .get_or_init(|| {
            let dir = tempfile::tempdir().expect("tempdir");
            let made = make_authority(dir.path(), "ca")
                && make_authority(dir.path(), "stranger")
                && make_server(dir.path(), "srv", "IP:127.0.0.1,DNS:localhost")
                && make_server(dir.path(), "misnamed", "DNS:other.example");
            if !made {
                let _ = writeln!(
                    io::stderr(),
                    "skipped: openssl is not available to make test certificates"
                );
                return None;
            }
            Some(Certs { dir })
        })
        .as_ref()
}

// ----- the origin: a TLS listener in front of a plain upstream ----------

/// Which key exchange groups the origin offers.
#[derive(Clone, Copy)]
enum Offers {
    /// Everything the provider has, the hybrid group included.
    Everything,
    /// `X25519` alone: an edge without post-quantum key exchange.
    ClassicalOnly,
}

fn server_config(certs: &Certs, name: &str, offers: Offers) -> Arc<ServerConfig> {
    let chain: Vec<CertificateDer<'static>> =
        CertificateDer::pem_file_iter(certs.path(&format!("{name}.pem")))
            .expect("certificate file")
            .collect::<Result<_, _>>()
            .expect("certificates");
    let key = PrivateKeyDer::from_pem_file(certs.path(&format!("{name}.key"))).expect("key");
    let mut provider = aws_lc_rs::default_provider();
    if matches!(offers, Offers::ClassicalOnly) {
        provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    }
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(TLS13)
        .expect("tls 1.3")
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("certificate and key");
    Arc::new(config)
}

/// A TLS listener on an ephemeral loopback port that forwards each
/// connection, decrypted, to a plain upstream on loopback.
struct Origin {
    port: u16,
    listener: Option<TcpListener>,
    /// The key exchange group of every handshake that completed.
    groups: Arc<Mutex<Vec<String>>>,
}

impl Origin {
    /// Binds the port, so the upstream can be told its canonical origin
    /// before anything is served.
    fn bind() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind origin");
        let port = listener.local_addr().expect("addr").port();
        Self {
            port,
            listener: Some(listener),
            groups: Arc::default(),
        }
    }

    fn url(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    /// Starts serving: TLS under `config`, forwarding to `upstream`.
    fn serve(&mut self, config: Arc<ServerConfig>, upstream: u16) {
        let listener = self.listener.take().expect("served once");
        let groups = Arc::clone(&self.groups);
        thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(socket) = socket else { continue };
                let config = Arc::clone(&config);
                let groups = Arc::clone(&groups);
                thread::spawn(move || forward(socket, config, upstream, &groups));
            }
        });
    }

    fn groups(&self) -> Vec<String> {
        self.groups.lock().expect("lock").clone()
    }
}

fn would_block(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// Serves one connection: the TLS handshake, then bytes both ways until
/// either side closes. One thread, alternating short reads.
fn forward(
    socket: TcpStream,
    config: Arc<ServerConfig>,
    upstream: u16,
    groups: &Mutex<Vec<String>>,
) {
    let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(connection) = ServerConnection::new(config) else {
        return;
    };
    let mut tls = StreamOwned::new(connection, socket);
    while tls.conn.is_handshaking() {
        if tls.conn.complete_io(&mut tls.sock).is_err() {
            return;
        }
    }
    let group = tls
        .conn
        .negotiated_key_exchange_group()
        .map_or_else(|| "none".to_owned(), |group| format!("{:?}", group.name()));
    groups.lock().expect("lock").push(group);

    let Ok(mut plain) = TcpStream::connect(("127.0.0.1", upstream)) else {
        return;
    };
    let tick = Some(Duration::from_millis(5));
    let _ = tls.sock.set_read_timeout(tick);
    let _ = plain.set_read_timeout(tick);
    let mut buffer = [0u8; 16 * 1024];
    let mut client_open = true;
    loop {
        if client_open {
            match tls.read(&mut buffer) {
                Ok(0) => {
                    client_open = false;
                    let _ = plain.shutdown(Shutdown::Write);
                }
                Ok(n) => {
                    if plain.write_all(&buffer[..n]).is_err() {
                        break;
                    }
                }
                Err(err) if would_block(&err) => {}
                Err(_) => break,
            }
        }
        match plain.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if tls
                    .write_all(&buffer[..n])
                    .and_then(|()| tls.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(err) if would_block(&err) => {}
            Err(_) => break,
        }
    }
    tls.conn.send_close_notify();
    let _ = tls.flush();
}

/// An origin in front of a stand-in gate that serves the origin's URL as
/// its canonical origin, with the tenant an active member.
struct Deployment {
    origin: Origin,
    gate: StandInGate,
}

fn deployment(certs: &Certs, certificate: &str, offers: Offers) -> Deployment {
    let mut origin = Origin::bind();
    let gate = StandInGate::start_at(node(), &origin.url());
    gate.add_member(tenant(), MemberState::Active);
    origin.serve(server_config(certs, certificate, offers), gate.port);
    Deployment { origin, gate }
}

/// Runs a tenant command with `--origin` and nothing else from the
/// environment: no `--connect`.
fn run(fx: &Fixture, origin: &str, extra: &[&str], args: &[&str]) -> Run {
    let mut all: Vec<&str> = args.to_vec();
    all.extend_from_slice(&["--origin", origin]);
    all.extend_from_slice(extra);
    fx.run_env("http://127.0.0.1:9", &all, &[])
}

fn unreachable(run: &Run) {
    assert_eq!(
        run.code,
        i32::from(exit::UNREACHABLE),
        "stdout: {}\nstderr: {}",
        run.stdout,
        run.stderr
    );
}

// ----- PO1, PO9, PO14: a signed request over TLS -------------------------

#[test]
fn a_signed_request_over_tls_is_accepted_under_the_hybrid_group() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::Everything);
    let ca = certs.text("ca.pem");
    let pk = tenant().to_hex();
    let file = fx.path("x.txt");
    std::fs::write(&file, b"hello origin\n").expect("write");
    let file = file.to_str().expect("utf8").to_owned();

    let put = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &ca],
        &["pod", "put", "private/x.txt", &file],
    );
    assert_eq!(put.code, 0, "stderr: {}", put.stderr);
    let requests = d.gate.take();
    assert_eq!(requests.len(), 1, "one request reached the gate");
    let request = &requests[0];
    // The gate saw what it would see behind a tunnel: the public Host, a
    // signature over the canonical https:// URL, a Content-Length body.
    assert_eq!(
        request.header("host"),
        Some(format!("127.0.0.1:{}", d.origin.port).as_str())
    );
    assert_eq!(request.target, format!("/pods/{pk}/private/x.txt"));
    assert_eq!(
        request.signer,
        Some(tenant()),
        "verified for the https origin"
    );
    assert_eq!(request.header("content-length"), Some("13"));
    assert!(request.header("transfer-encoding").is_none());
    assert_eq!(
        d.gate.with(|st| st.pods[&request.target].bytes.clone()),
        b"hello origin\n"
    );

    let ls = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &ca],
        &["pod", "ls", "private/"],
    );
    assert_eq!(ls.code, 0, "stderr: {}", ls.stderr);
    assert!(ls.stdout.contains("x.txt"), "{}", ls.stdout);

    assert_eq!(d.gate.violations(), Vec::<String>::new());
    let groups = d.origin.groups();
    assert_ne!(groups.len(), 0, "at least one handshake completed");
    assert!(
        groups.iter().all(|group| group == HYBRID),
        "every session used the hybrid group: {groups:?}"
    );
}

// ----- PO11: the strict mode against an edge that has the group ---------

#[test]
fn require_hybrid_succeeds_against_an_origin_with_the_hybrid_group() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::Everything);
    let ca = certs.text("ca.pem");
    let by_flag = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &ca, "--require-hybrid"],
        &["pod", "ls"],
    );
    assert_eq!(by_flag.code, 0, "stderr: {}", by_flag.stderr);
    let by_environment = fx.run_env(
        "http://127.0.0.1:9",
        &["pod", "ls"],
        &[
            ("STRATUM_ORIGIN", &d.origin.url()),
            ("STRATUM_CA_FILE", &ca),
            ("STRATUM_REQUIRE_HYBRID", "true"),
        ],
    );
    assert_eq!(by_environment.code, 0, "stderr: {}", by_environment.stderr);
    assert_eq!(d.origin.groups(), [HYBRID, HYBRID]);
}

// ----- PO10, PO11: an edge without the hybrid group ----------------------

#[test]
fn an_origin_without_the_hybrid_group_is_accepted_by_default_and_refused_when_required() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::ClassicalOnly);
    let ca = certs.text("ca.pem");

    let preferred = run(&fx, &d.origin.url(), &["--ca-file", &ca], &["pod", "ls"]);
    assert_eq!(preferred.code, 0, "stderr: {}", preferred.stderr);
    assert_eq!(d.origin.groups(), ["X25519"], "a classical group was used");
    assert_eq!(d.gate.take().len(), 1);

    let required = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &ca, "--require-hybrid"],
        &["pod", "ls"],
    );
    unreachable(&required);
    assert!(
        required.stderr.contains("tls:") && required.stderr.contains(HYBRID),
        "{}",
        required.stderr
    );
    assert!(
        d.gate.take().is_empty(),
        "no request, so no signature, was sent"
    );
    assert_eq!(
        d.origin.groups(),
        ["X25519"],
        "the handshake did not complete"
    );
}

// ----- PO6, PO20: certificates -------------------------------------------

#[test]
fn a_certificate_that_is_not_trusted_or_not_for_the_name_is_refused_before_anything_is_sent() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::Everything);

    // An authority the client was not told to trust.
    let stranger = certs.text("stranger.pem");
    let untrusted = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &stranger],
        &["pod", "ls"],
    );
    unreachable(&untrusted);
    assert!(
        untrusted
            .stderr
            .contains("tls: the server's certificate does not chain to a trusted root"),
        "{}",
        untrusted.stderr
    );
    assert!(
        untrusted.stderr.contains(&d.origin.url()),
        "{}",
        untrusted.stderr
    );

    // The built-in public roots do not hold the test authority either, and
    // there is no flag that would make the client carry on.
    let public_roots = run(&fx, &d.origin.url(), &[], &["pod", "ls"]);
    unreachable(&public_roots);
    assert!(
        public_roots
            .stderr
            .contains("does not chain to a trusted root"),
        "{}",
        public_roots.stderr
    );

    // A trusted authority, but a certificate for another name.
    let misnamed = deployment(certs, "misnamed", Offers::Everything);
    let ca = certs.text("ca.pem");
    let wrong_name = run(
        &fx,
        &misnamed.origin.url(),
        &["--ca-file", &ca],
        &["pod", "ls"],
    );
    unreachable(&wrong_name);
    assert!(
        wrong_name
            .stderr
            .contains("tls: the server's certificate is for another name"),
        "{}",
        wrong_name.stderr
    );

    assert!(d.gate.take().is_empty(), "nothing reached the gate");
    assert!(misnamed.gate.take().is_empty(), "nothing reached the gate");
    assert!(d.origin.groups().is_empty(), "no handshake completed");
}

// ----- PO5: TLS 1.2 ------------------------------------------------------

/// An `openssl s_server` that speaks TLS 1.2 and nothing else.
struct Tls12Server {
    child: Child,
    port: u16,
}

impl Drop for Tls12Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tls12_server(certs: &Certs) -> Tls12Server {
    let port = TcpListener::bind(("127.0.0.1", 0))
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let child = Command::new("openssl")
        .args([
            "s_server",
            "-accept",
            &format!("127.0.0.1:{port}"),
            "-cert",
            &certs.text("srv.pem"),
            "-key",
            &certs.text("srv.key"),
            "-tls1_2",
            "-www",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("openssl s_server");
    let server = Tls12Server { child, port };
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "openssl s_server did not start");
        thread::sleep(Duration::from_millis(20));
    }
    server
}

#[test]
fn a_server_that_offers_only_tls_1_2_is_refused() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let server = tls12_server(certs);
    let ca = certs.text("ca.pem");
    let origin = format!("https://127.0.0.1:{}", server.port);

    // The server is what it claims: a TLS 1.2 client completes a handshake
    // with it. (The test's own client; the workspace builds rustls without
    // TLS 1.2, so this is checked with openssl.)
    let handshake = Command::new("openssl")
        .args([
            "s_client",
            "-connect",
            &format!("127.0.0.1:{}", server.port),
            "-tls1_2",
            "-CAfile",
            &ca,
            "-verify_return_error",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("openssl s_client");
    assert!(
        handshake.status.success(),
        "the tls 1.2 server answers tls 1.2: {}",
        String::from_utf8_lossy(&handshake.stderr)
    );

    let refused = run(&fx, &origin, &["--ca-file", &ca], &["pod", "ls"]);
    unreachable(&refused);
    assert!(
        refused.stderr.contains("tls 1.3 only"),
        "{}",
        refused.stderr
    );
}

// ----- PO15, PO16: another origin ----------------------------------------

/// Opens TLS 1.3 to the origin as the test itself, trusting the test
/// authority, to send bytes the client would never send.
fn raw_tls(certs: &Certs, port: u16) -> StreamOwned<ClientConnection, TcpStream> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_file_iter(certs.path("ca.pem")).expect("ca file") {
        roots.add(certificate.expect("certificate")).expect("root");
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(TLS13)
        .expect("tls 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from("127.0.0.1").expect("name");
    let connection = ClientConnection::new(Arc::new(config), name).expect("client");
    let socket = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    StreamOwned::new(connection, socket)
}

#[test]
fn a_request_signed_for_another_origin_is_refused_through_the_origin() {
    let Some(certs) = certs() else { return };
    let d = deployment(certs, "srv", Offers::Everything);
    let pk = tenant().to_hex();
    let target = format!("/pods/{pk}/");
    let now = UnixTime::from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    );
    let authority = format!("127.0.0.1:{}", d.origin.port);

    for (signed_for, expect_signer) in [
        (format!("https://other.example{target}"), None),
        (format!("http://{authority}{target}"), None),
        (format!("{}{target}", d.origin.url()), Some(tenant())),
    ] {
        let authorization = key(OPERATOR_SECRET_HEX)
            .sign_request(
                &ExpectedRequest::new("GET", &signed_for, None),
                now,
                &[7; 32],
            )
            .expect("sign");
        let mut tls = raw_tls(certs, d.origin.port);
        write!(
            tls,
            "GET {target} HTTP/1.1\r\nHost: {authority}\r\nAccept: */*\r\n\
             Authorization: {authorization}\r\nConnection: close\r\n\r\n"
        )
        .expect("send");
        let mut response = Vec::new();
        let _ = tls.read_to_end(&mut response);
        let status = String::from_utf8_lossy(&response)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned();
        let requests = d.gate.take();
        assert_eq!(requests.len(), 1, "{signed_for}");
        assert_eq!(requests[0].signer, expect_signer, "{signed_for}");
        // The stand-in answers 400 to a signature it cannot verify and
        // records why; the real gate answers 401 (its own
        // `tests/gate/decisions.rs`, "other origin").
        let refused = status.starts_with("HTTP/1.1 400");
        assert_eq!(refused, expect_signer.is_none(), "{signed_for}: {status}");
    }
    let violations = d.gate.violations();
    assert_eq!(violations.len(), 2, "{violations:?}");
    assert!(
        violations
            .iter()
            .all(|violation| violation.contains("signature")),
        "refused for the signature alone, with the canonical Host: {violations:?}"
    );
}

#[test]
fn the_client_cannot_be_pointed_at_one_origin_while_signing_for_another() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::Everything);
    let ca = certs.text("ca.pem");
    // The same listener under its other certificate name. The client signs
    // for, and names in Host, the origin it was given; the gate's canonical
    // origin is the 127.0.0.1 spelling, so it verifies nothing.
    let alias = format!("https://localhost:{}", d.origin.port);
    let aliased = run(&fx, &alias, &["--ca-file", &ca], &["pod", "ls"]);
    assert_ne!(aliased.code, 0, "stdout: {}", aliased.stdout);
    let requests = d.gate.take();
    assert!(!requests.is_empty(), "stderr: {}", aliased.stderr);
    for request in &requests {
        assert_eq!(
            request.header("host"),
            Some(format!("localhost:{}", d.origin.port).as_str())
        );
        assert_eq!(request.signer, None, "not valid for the canonical origin");
    }
    assert!(
        d.gate
            .violations()
            .iter()
            .any(|violation| violation.contains("host")),
        "the gate noticed the host: {:?}",
        d.gate.violations()
    );
}

// ----- PO13: redirects ---------------------------------------------------

#[test]
fn a_redirect_from_the_origin_is_not_followed() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let d = deployment(certs, "srv", Offers::Everything);
    let ca = certs.text("ca.pem");
    let target = format!("/pods/{}/private/moved.txt", tenant().to_hex());
    d.gate.with(|st| {
        st.redirects.insert(target.clone());
    });
    let out = fx.path("moved.txt");
    let get = run(
        &fx,
        &d.origin.url(),
        &["--ca-file", &ca],
        &[
            "pod",
            "get",
            "private/moved.txt",
            "-o",
            out.to_str().expect("utf8"),
        ],
    );
    assert_ne!(get.code, 0, "stdout: {}", get.stdout);
    let requests = d.gate.take();
    assert_eq!(requests.len(), 1, "the redirect was not followed");
    assert_eq!(requests[0].target, target);
    assert!(!out.exists(), "nothing was written");
}

// ----- PO2, PO3, PO4, PO8: refusals before any connection ---------------

#[test]
fn plain_http_is_only_sent_to_loopback_and_tls_options_need_a_tls_transport() {
    let fx = Fixture::new();
    let usage = |args: &[&str]| {
        let run = fx.run_env("http://127.0.0.1:9", args, &[]);
        assert_eq!(
            run.code,
            i32::from(exit::USAGE),
            "{args:?}\nstderr: {}",
            run.stderr
        );
        run.stderr
    };

    // PO3: plain http to anything but loopback.
    let far = usage(&["pod", "ls", "--origin", "http://stratum.example:7461"]);
    assert!(far.contains("not a loopback address"), "{far}");
    usage(&["pod", "ls", "--origin", "http://192.0.2.1:7461"]);
    usage(&[
        "pod",
        "ls",
        "--origin",
        "https://stratum.example",
        "--connect",
        "192.0.2.1:7461",
    ]);
    usage(&[
        "pod",
        "ls",
        "--origin",
        "https://stratum.example",
        "--connect",
        "stratum.example:443",
    ]);

    // PO4: the administrator API stays on loopback http.
    let run = Fixture::new().run("https://127.0.0.1:7460", &["status"]);
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);
    assert!(run.stderr.contains("--origin"), "{}", run.stderr);
    let run = Fixture::new().run("http://192.0.2.1:7460", &["status"]);
    assert_eq!(run.code, i32::from(exit::USAGE), "stderr: {}", run.stderr);

    // PO2: the tls options have no effect on the loopback transport.
    for extra in [
        &["--require-hybrid"][..],
        &["--ca-file", "/etc/hostname"][..],
    ] {
        let mut args = vec![
            "pod",
            "ls",
            "--origin",
            "https://stratum.example",
            "--connect",
            "127.0.0.1:9",
        ];
        args.extend_from_slice(extra);
        let refused = usage(&args);
        assert!(refused.contains("--connect"), "{refused}");
    }
    let refused = usage(&[
        "pod",
        "ls",
        "--origin",
        "http://127.0.0.1:9",
        "--require-hybrid",
    ]);
    assert!(refused.contains("http:// origin"), "{refused}");

    // PO8: a root file that cannot be used, before any connection (port 9
    // would refuse one, with another exit code).
    let missing = fx.path("missing.pem");
    let empty = fx.path("empty.pem");
    std::fs::write(&empty, "").expect("write");
    let open = fx.path("open.pem");
    std::fs::write(&open, "").expect("write");
    // Set after creation, so the process umask does not narrow it.
    std::fs::set_permissions(
        &open,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o666),
    )
    .expect("chmod");
    for (file, reason) in [
        (&missing, "--ca-file"),
        (&empty, "holds no usable certificate"),
        (&open, "may write it"),
    ] {
        let refused = usage(&[
            "pod",
            "ls",
            "--origin",
            "https://127.0.0.1:9",
            "--ca-file",
            file.to_str().expect("utf8"),
        ]);
        assert!(refused.contains(reason), "{refused}");
    }
}

// ----- PO18: attach ------------------------------------------------------

const TICKET: &str = "5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d5d";

/// What the stand-in session server saw.
#[derive(Default)]
struct SessionLog {
    /// `method target` of each request whose signature verified for the
    /// canonical URL.
    verified: Vec<String>,
    /// Anything that was not as the contract says.
    problems: Vec<String>,
    /// The bytes the client sent as terminal input.
    input: Vec<u8>,
}

/// A request as the stand-in session server read it.
struct PlainRequest {
    request_line: String,
    /// Header names lowercased.
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl PlainRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Reads a request head and `Content-Length` body from a plain socket.
fn read_plain_request(socket: &mut TcpStream) -> Option<PlainRequest> {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        if socket.read(&mut byte).ok()? == 0 {
            return None;
        }
        raw.push(byte[0]);
    }
    let text = String::from_utf8(raw).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map_or(0, |(_, value)| value.parse().expect("content-length"));
    let mut body = vec![0u8; length];
    socket.read_exact(&mut body).ok()?;
    Some(PlainRequest {
        request_line,
        headers,
        body,
    })
}

/// The stream side of the stand-in session server: completes the WebSocket
/// upgrade, greets, echoes terminal input until a line arrives, and closes.
fn serve_stream(socket: &mut TcpStream, request: &PlainRequest, log: &Mutex<SessionLog>) {
    if request.header(&ATTACH_TICKET_HEADER.to_ascii_lowercase()) != Some(TICKET) {
        log.lock()
            .expect("lock")
            .problems
            .push("the stream request did not carry the ticket".to_owned());
    }
    let accept = ws::accept_key(request.header("sec-websocket-key").unwrap_or_default());
    let _ = write!(
        socket,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    let _ = socket.write_all(&ws::encode_frame(
        ws::Opcode::Binary,
        b"worker ready\r\n",
        None,
    ));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    'stream: while let Ok(read) = socket.read(&mut chunk) {
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        while let Ok(Some((frame, used))) = ws::decode_frame(&buffer, ws::Role::Server) {
            buffer.drain(..used);
            if frame.opcode != ws::Opcode::Binary {
                continue;
            }
            let mut echoed = b"echo: ".to_vec();
            echoed.extend_from_slice(&frame.payload);
            let _ = socket.write_all(&ws::encode_frame(ws::Opcode::Binary, &echoed, None));
            let mut log = log.lock().expect("lock");
            log.input.extend_from_slice(&frame.payload);
            if log.input.ends_with(b"\n") {
                break 'stream;
            }
        }
    }
    let _ = socket.write_all(&ws::encode_frame(ws::Opcode::Close, &[], None));
}

/// Serves one connection of the session routes: the ticket request, or the
/// stream upgrade followed by a short terminal exchange.
fn session_connection(mut socket: TcpStream, origin: &str, log: &Mutex<SessionLog>) {
    let _ = socket.set_read_timeout(Some(Duration::from_secs(10)));
    let Some(request) = read_plain_request(&mut socket) else {
        return;
    };
    let header = |name: &str| request.header(name);
    let request_line = request.request_line.as_str();
    let body = &request.body;
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let now = UnixTime::from_secs(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    );
    let signed_body = (method == "POST").then_some(body.as_slice());
    let url = format!("{origin}{target}");
    let verified = header("authorization").is_some_and(|authorization| {
        verify_request(
            authorization,
            &ExpectedRequest::new(method, &url, signed_body),
            now,
            &RequestPolicy::new(),
        )
        .is_ok()
    });
    {
        let mut log = log.lock().expect("lock");
        if verified {
            log.verified.push(format!("{method} {target}"));
        } else {
            log.problems
                .push(format!("{request_line}: not signed for {url}"));
        }
        let authority = origin.split_once("://").map_or(origin, |(_, rest)| rest);
        if header("host") != Some(authority) {
            log.problems
                .push(format!("{request_line}: host {:?}", header("host")));
        }
    }
    if !verified {
        let _ = socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    match (method, target) {
        ("POST", "/api/v1/sessions/attach") => {
            let reply = serde_json::json!({
                "ticket": TICKET,
                "expires_at": now.as_secs() + 60,
                "slot": "default",
                "session": "main",
            })
            .to_string();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
        ("GET", "/api/v1/sessions/stream") => serve_stream(&mut socket, &request, log),
        _ => {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        }
    }
}

#[test]
fn attach_streams_a_terminal_over_tls() {
    let Some(certs) = certs() else { return };
    let fx = Fixture::new();
    let mut origin = Origin::bind();
    let url = origin.url();
    let log = Arc::new(Mutex::new(SessionLog::default()));
    let sessions = TcpListener::bind(("127.0.0.1", 0)).expect("bind sessions");
    let sessions_port = sessions.local_addr().expect("addr").port();
    {
        let log = Arc::clone(&log);
        let url = url.clone();
        thread::spawn(move || {
            for socket in sessions.incoming() {
                let Ok(socket) = socket else { continue };
                let log = Arc::clone(&log);
                let url = url.clone();
                thread::spawn(move || session_connection(socket, &url, &log));
            }
        });
    }
    origin.serve(
        server_config(certs, "srv", Offers::Everything),
        sessions_port,
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_stratum"))
        .args([
            "attach",
            "--origin",
            &url,
            "--ca-file",
            &certs.text("ca.pem"),
            "--require-hybrid",
        ])
        .env_clear()
        .env("STRATUM_URL", "http://127.0.0.1:9")
        .env("STRATUM_KEY_FILE", &fx.key_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run stratum attach");
    // Standard input stays open until the stream ends, as a terminal would.
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(b"uname\n").expect("terminal input");
    stdin.flush().expect("flush");
    let output = child.wait_with_output().expect("stratum attach");
    drop(stdin);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(stdout.contains("worker ready"), "stdout: {stdout}");
    assert!(stdout.contains("echo: uname"), "stdout: {stdout}");

    let log = log.lock().expect("lock");
    assert_eq!(log.problems, Vec::<String>::new());
    assert_eq!(
        log.verified,
        [
            "POST /api/v1/sessions/attach",
            "GET /api/v1/sessions/stream"
        ],
        "both requests were signed for the canonical https:// url"
    );
    assert_eq!(log.input, b"uname\n");
    assert_eq!(
        origin.groups(),
        [HYBRID, HYBRID],
        "the ticket request and the stream each used the hybrid group"
    );
}
