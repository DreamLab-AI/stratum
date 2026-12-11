//! Step 4f, slice 3: the per-lease sockets, the poll and the end-to-end
//! path through a real Unix socket (SJ101, SJ102, SJ103), with the same
//! fake resolver and connector as `tests/jobs.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    reason = "a test double and its helpers: a panic is the assertion, and the async trait signatures are fixed by the trait"
)]

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stratum_egress::jobs::{
    bind_lease, lease_dirs, poll_once, remove_lease, Connector, Egress, Limits, PollOutcome,
    PollerConfig, Resolver, Sockets,
};
use stratum_node_core::EgressDestination;
use stratum_work_wire::egress::{EgressLeaseView, EgressPoll, EgressView};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::BootId;
use tokio::io::{duplex, AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::net::{UnixListener, UnixStream};

#[derive(Clone)]
struct Public;

impl Resolver for Public {
    async fn resolve(&self, _: &str, _: u16) -> io::Result<Vec<IpAddr>> {
        Ok(vec!["93.184.216.34".parse().unwrap()])
    }
}

/// Echoes whatever it is sent.
#[derive(Clone)]
struct Echo;

impl Connector for Echo {
    type Stream = DuplexStream;

    async fn connect(&self, _: SocketAddr) -> io::Result<DuplexStream> {
        let (near, mut far) = duplex(4096);
        tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok(n) = far.read(&mut buf).await {
                if n == 0 || far.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        });
        Ok(near)
    }
}

/// A real `ClientHello` naming `host`, made by rustls's own client.
fn hello(host: &str) -> Vec<u8> {
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let mut connection = rustls::ClientConnection::new(
        std::sync::Arc::new(config),
        rustls::pki_types::ServerName::try_from(host.to_owned()).unwrap(),
    )
    .unwrap();
    let mut out = Vec::new();
    connection.write_tls(&mut out).unwrap();
    out
}

fn lease(n: u8) -> LeaseId {
    LeaseId::from_bytes([n; 16])
}

fn view_of(leases: &[u8]) -> EgressView {
    EgressView {
        fresh_secs: 300,
        lan_cidrs: Vec::new(),
        leases: leases
            .iter()
            .map(|n| EgressLeaseView {
                lease: lease(*n),
                expires_in_secs: 600,
                destinations: vec![EgressDestination::new("api.example.org", 443).unwrap()],
                lan_destinations: Vec::new(),
                max_bytes: 1 << 20,
                carried: 0,
            })
            .collect(),
    }
}

/// What the runner does before it creates the job: makes the lease's
/// directory. The service never does.
fn runner_makes(bridge: &Path, n: u8) {
    std::fs::create_dir(bridge.join(lease(n).to_hex())).unwrap();
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn sj102_a_lease_socket_has_the_mode_the_bridge_expects_and_the_directory_is_left_as_made() {
    let dir = tempfile::tempdir().unwrap();
    runner_makes(dir.path(), 1);
    let lease_dir = dir.path().join(lease(1).to_hex());
    std::fs::set_permissions(&lease_dir, std::fs::Permissions::from_mode(0o770)).unwrap();
    let _listener = bind_lease(dir.path(), &lease(1)).unwrap();
    assert_eq!(mode(&lease_dir), 0o770, "the service does not chmod it");
    let socket = lease_dir.join("egress.sock");
    assert!(std::fs::symlink_metadata(&socket)
        .unwrap()
        .file_type()
        .is_socket());
    assert_eq!(mode(&socket), 0o660);
}

#[test]
fn sj102_a_stale_socket_is_replaced_and_anything_else_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    runner_makes(dir.path(), 1);
    drop(bind_lease(dir.path(), &lease(1)).unwrap());
    // The listener is gone, its socket file is stale: bound again.
    bind_lease(dir.path(), &lease(1)).unwrap();

    // A lease entry that is a file, and a socket path that is a file.
    std::fs::write(dir.path().join(lease(2).to_hex()), b"x").unwrap();
    assert_eq!(
        bind_lease(dir.path(), &lease(2)).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    std::fs::create_dir(dir.path().join(lease(3).to_hex())).unwrap();
    std::fs::write(dir.path().join(lease(3).to_hex()).join("egress.sock"), b"x").unwrap();
    assert_eq!(
        bind_lease(dir.path(), &lease(3)).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(
        remove_lease(dir.path(), &lease(3)).is_err(),
        "a file is not removed as a socket"
    );
    assert!(dir
        .path()
        .join(lease(3).to_hex())
        .join("egress.sock")
        .exists());
}

/// SJ120: the service never makes a lease's directory: a lease whose
/// directory the runner has not made is not bound, and no directory appears.
#[test]
fn sj120_the_service_does_not_make_the_lease_directory() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        bind_lease(dir.path(), &lease(1)).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(
        !dir.path().join(lease(1).to_hex()).exists(),
        "nothing was made"
    );
}

/// SJ120: a symlink at the lease's entry, where the runner made a
/// directory, is refused and not followed: nothing is bound through it.
#[test]
fn sj120_a_symlink_at_the_lease_entry_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join(lease(1).to_hex())).unwrap();
    assert_eq!(
        bind_lease(dir.path(), &lease(1)).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(
        std::fs::read_dir(elsewhere.path())
            .unwrap()
            .next()
            .is_none(),
        "nothing was bound through the link"
    );
    assert!(remove_lease(dir.path(), &lease(1)).is_err());
}

/// SJ120: removal takes the socket and leaves the directory, which is the
/// runner's; only lease-named directories are listed.
#[test]
fn sj120_removal_takes_the_socket_and_leaves_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    runner_makes(dir.path(), 1);
    drop(bind_lease(dir.path(), &lease(1)).unwrap());
    std::fs::create_dir(dir.path().join("lost+found")).unwrap();
    std::fs::create_dir(dir.path().join(lease(0xab).to_hex().to_uppercase())).unwrap();
    std::fs::write(dir.path().join(lease(3).to_hex()), b"x").unwrap();
    assert_eq!(lease_dirs(dir.path()).unwrap(), [lease(1)]);
    remove_lease(dir.path(), &lease(1)).unwrap();
    assert!(dir.path().join(lease(1).to_hex()).is_dir(), "kept");
    assert!(!dir
        .path()
        .join(lease(1).to_hex())
        .join("egress.sock")
        .exists());
    assert!(
        remove_lease(dir.path(), &lease(9)).is_ok(),
        "an absent one is not an error"
    );
}

#[tokio::test]
async fn sj101_sockets_follow_the_view_and_a_tunnel_runs_through_a_real_socket() {
    let dir = tempfile::tempdir().unwrap();
    let egress = Egress::new(Public, Echo, Limits::default());
    let sockets = Sockets::new(dir.path());
    // A socket a stopped service left, for a lease nobody lists.
    runner_makes(dir.path(), 7);
    drop(bind_lease(dir.path(), &lease(7)).unwrap());

    // The runner has made the directories of leases 1 and 2.
    runner_makes(dir.path(), 1);
    runner_makes(dir.path(), 2);
    egress.apply_view(&view_of(&[1, 2, 3]));
    sockets.sync(&egress);
    assert_eq!(
        sockets.held(),
        [lease(1), lease(2)],
        "lease 3 has no directory yet and is not held"
    );
    assert!(
        !dir.path()
            .join(lease(7).to_hex())
            .join("egress.sock")
            .exists(),
        "the stale socket is swept"
    );
    assert!(
        dir.path().join(lease(7).to_hex()).is_dir(),
        "and its directory, the runner's, stays"
    );
    // The runner makes lease 3's directory: the next sync binds it.
    runner_makes(dir.path(), 3);
    sockets.sync(&egress);
    assert_eq!(sockets.held(), [lease(1), lease(2), lease(3)]);
    egress.apply_view(&view_of(&[1, 2]));
    sockets.sync(&egress);

    let mut stream = UnixStream::connect(dir.path().join(lease(1).to_hex()).join("egress.sock"))
        .await
        .unwrap();
    stream
        .write_all(b"CONNECT api.example.org:443 HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0u8; 39];
    stream.read_exact(&mut head).await.unwrap();
    assert!(
        head.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    // An external tunnel opens with a TLS hello naming the destination; the
    // echo gives it back.
    let first = hello("api.example.org");
    stream.write_all(&first).await.unwrap();
    let mut echoed = vec![0u8; first.len()];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(echoed, first);

    // Lease 2 leaves the view: its socket goes, its directory stays; lease
    // 1's socket stays.
    egress.apply_view(&view_of(&[1]));
    sockets.sync(&egress);
    assert_eq!(sockets.held(), [lease(1)]);
    assert!(!dir
        .path()
        .join(lease(2).to_hex())
        .join("egress.sock")
        .exists());
    assert!(dir.path().join(lease(2).to_hex()).is_dir());
    assert!(dir
        .path()
        .join(lease(1).to_hex())
        .join("egress.sock")
        .exists());

    // Dropping the manager removes its sockets and no directory.
    drop(sockets);
    assert!(!dir
        .path()
        .join(lease(1).to_hex())
        .join("egress.sock")
        .exists());
    assert!(dir.path().join(lease(1).to_hex()).is_dir());
}

/// A stand-in controller: records each poll body and answers as told.
struct Controller {
    polls: Arc<Mutex<Vec<EgressPoll>>>,
    answer: Arc<Mutex<(u16, Vec<u8>)>>,
}

fn controller(path: &Path, status: u16, view: &EgressView) -> Controller {
    let listener = UnixListener::bind(path).unwrap();
    let polls: Arc<Mutex<Vec<EgressPoll>>> = Arc::default();
    let answer = Arc::new(Mutex::new((status, serde_json::to_vec(view).unwrap())));
    let (p, a) = (Arc::clone(&polls), Arc::clone(&answer));
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                raw.extend_from_slice(&chunk[..n]);
                if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
                    let want: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|v| v.parse().ok())
                        .unwrap();
                    if raw.len() >= split + 4 + want {
                        p.lock().unwrap().push(
                            serde_json::from_slice(&raw[split + 4..split + 4 + want]).unwrap(),
                        );
                        break;
                    }
                }
            }
            let (status, body) = a.lock().unwrap().clone();
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });
    Controller { polls, answer }
}

#[tokio::test]
async fn the_poll_reports_what_is_held_and_applies_the_view_it_is_answered_with() {
    let dir = tempfile::tempdir().unwrap();
    let bridge = dir.path().join("bridge");
    std::fs::create_dir(&bridge).unwrap();
    runner_makes(&bridge, 1);
    let socket = dir.path().join("egress.sock");
    let controller = controller(&socket, 200, &view_of(&[1]));
    let config = PollerConfig {
        controller_socket: socket,
        boot: BootId::from_bytes([5; 16]),
        own_networks: || Some(Vec::new()),
    };
    let egress = Egress::new(Public, Echo, Limits::default());
    let sockets = Sockets::new(&bridge);

    assert_eq!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Applied
    );
    assert_eq!(egress.leases_served(), [lease(1)]);
    assert_eq!(sockets.held(), [lease(1)]);
    // The second poll says the socket is held.
    assert_eq!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Applied
    );
    {
        let polls = controller.polls.lock().unwrap();
        assert_eq!(polls[0].boot, BootId::from_bytes([5; 16]));
        assert!(polls[0].held.is_empty(), "the first poll holds nothing yet");
        assert_eq!(polls[1].held, [lease(1)]);
    }

    // A 409 means a newer service took over: everything is closed.
    *controller.answer.lock().unwrap() = (409, b"{}".to_vec());
    assert_eq!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Replaced
    );
    assert_eq!(egress.leases_served(), Vec::<LeaseId>::new());
    assert_eq!(sockets.held(), Vec::<LeaseId>::new());
    assert!(!egress.view_is_fresh());
    // SJ120: and the bridge is left alone: the newer service's socket is at
    // the same path and is not unlinked from under it.
    assert!(
        bridge.join(lease(1).to_hex()).join("egress.sock").exists(),
        "a replaced service does not touch the bridge"
    );
}

#[tokio::test]
async fn an_unreachable_or_garbled_controller_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("egress.sock");
    let config = PollerConfig {
        controller_socket: socket.clone(),
        boot: BootId::from_bytes([5; 16]),
        own_networks: || Some(Vec::new()),
    };
    let egress = Egress::new(Public, Echo, Limits::default());
    let sockets = Sockets::new(dir.path().join("bridge"));
    assert!(matches!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Failed(_)
    ));
    let controller = controller(&socket, 200, &view_of(&[1]));
    *controller.answer.lock().unwrap() = (200, b"not json".to_vec());
    assert!(matches!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Failed(_)
    ));
    *controller.answer.lock().unwrap() = (500, b"{}".to_vec());
    assert!(matches!(
        poll_once(&config, &egress, &sockets).await,
        PollOutcome::Failed(_)
    ));
    assert_eq!(egress.leases_served(), Vec::<LeaseId>::new());
    assert!(!egress.view_is_fresh(), "no view was ever applied");
    tokio::time::sleep(Duration::from_millis(1)).await;
}
