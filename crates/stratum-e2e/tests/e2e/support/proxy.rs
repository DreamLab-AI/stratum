//! A recording TCP proxy placed between the gate and the pod server, so a
//! scenario can show that nothing reached the pod server during a window
//! (E3a.5, E3a.6) and inspect what the gate sent upstream (E3a.14).

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// What the proxy has seen, shared with its threads.
#[derive(Debug, Default)]
struct Seen {
    /// Every byte the gate sent towards the pod server, in arrival order.
    upstream: Mutex<Vec<u8>>,
}

/// A proxy listening on a loopback port and forwarding to `upstream`.
///
/// It records every byte sent towards the upstream. Responses are passed
/// back unrecorded.
#[derive(Debug)]
pub(crate) struct Recorder {
    addr: SocketAddr,
    seen: Arc<Seen>,
    stop: Arc<AtomicBool>,
}

impl Recorder {
    /// Starts a proxy to `upstream` on a free loopback port.
    pub(crate) fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the proxy");
        let addr = listener.local_addr().expect("proxy address");
        let seen = Arc::new(Seen::default());
        let stop = Arc::new(AtomicBool::new(false));
        {
            let seen = Arc::clone(&seen);
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                for incoming in listener.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(client) = incoming else { continue };
                    let seen = Arc::clone(&seen);
                    thread::spawn(move || relay(client, upstream, &seen));
                }
            });
        }
        Self { addr, seen, stop }
    }

    /// The address the gate is pointed at.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// How many bytes the gate has sent upstream so far.
    pub(crate) fn upstream_bytes(&self) -> u64 {
        u64::try_from(self.seen.upstream.lock().expect("proxy log").len()).expect("fits")
    }

    /// Everything the gate has sent upstream since `from` bytes, as text.
    pub(crate) fn upstream_since(&self, from: u64) -> String {
        let all = self.seen.upstream.lock().expect("proxy log");
        let from = usize::try_from(from).expect("offset fits").min(all.len());
        String::from_utf8_lossy(&all[from..]).into_owned()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(self.addr);
    }
}

/// Copies both directions between `client` and a new connection to
/// `upstream`, recording the client's bytes.
fn relay(client: TcpStream, upstream: SocketAddr, seen: &Arc<Seen>) {
    let Ok(server) = TcpStream::connect(upstream) else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let (Ok(mut client_read), Ok(mut server_write)) = (client.try_clone(), server.try_clone())
    else {
        return;
    };
    let seen = Arc::clone(seen);
    let up = thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match client_read.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    seen.upstream
                        .lock()
                        .expect("proxy log")
                        .extend_from_slice(&buf[..n]);
                    if server_write.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = server_write.shutdown(Shutdown::Write);
    });
    let mut server_read = server;
    let mut client_write = client;
    let mut buf = [0u8; 16 * 1024];
    loop {
        match server_read.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if client_write.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = client_write.shutdown(Shutdown::Write);
    let _ = up.join();
}
