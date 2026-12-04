//! A recording TCP proxy placed in front of the pod server, between it and
//! the gate or between it and the controller, so a scenario can show what
//! reached the pod server during a window (E3a.5, E3a.6) and inspect what
//! was sent upstream (E3a.14).

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// What the proxy has seen, shared with its threads.
#[derive(Debug, Default)]
struct Seen {
    /// Every byte sent towards the pod server, in arrival order.
    upstream: Mutex<Vec<u8>>,
    /// The bytes sent towards the pod server on each connection, one entry
    /// per accepted connection in the order they were accepted.
    connections: Mutex<Vec<Arc<Mutex<Vec<u8>>>>>,
}

/// A proxy listening on a loopback port and forwarding to `upstream`.
///
/// It records every byte sent towards the upstream, both as one stream and
/// per connection. Responses are passed back unrecorded.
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
                    let connection = Arc::new(Mutex::new(Vec::new()));
                    seen.connections
                        .lock()
                        .expect("proxy log")
                        .push(Arc::clone(&connection));
                    let seen = Arc::clone(&seen);
                    thread::spawn(move || relay(client, upstream, &seen, &connection));
                }
            });
        }
        Self { addr, seen, stop }
    }

    /// The address the gate or the controller is pointed at.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// How many bytes have been sent upstream so far.
    pub(crate) fn upstream_bytes(&self) -> u64 {
        u64::try_from(self.seen.upstream.lock().expect("proxy log").len()).expect("fits")
    }

    /// Everything sent upstream since `from` bytes, as text.
    pub(crate) fn upstream_since(&self, from: u64) -> String {
        let all = self.seen.upstream.lock().expect("proxy log");
        let from = usize::try_from(from).expect("offset fits").min(all.len());
        String::from_utf8_lossy(&all[from..]).into_owned()
    }

    /// How many connections the proxy has accepted so far.
    pub(crate) fn connections(&self) -> usize {
        self.seen.connections.lock().expect("proxy log").len()
    }

    /// The request lines sent on the connections accepted since the first
    /// `from`, every request on each, in order (an empty connection gives
    /// none). A request line is a line, at the start of a connection or
    /// after a blank line, of the form `<METHOD> <target> HTTP/1.1`.
    pub(crate) fn request_lines_since(&self, from: usize) -> Vec<String> {
        let connections = self.seen.connections.lock().expect("proxy log");
        connections
            .iter()
            .skip(from)
            .flat_map(|connection| {
                let bytes = connection.lock().expect("proxy log").clone();
                request_lines(&bytes)
            })
            .collect()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the accept loop so it sees the flag.
        let _ = TcpStream::connect(self.addr);
    }
}

/// The request lines in one connection's bytes: its first line, whatever
/// it holds, and each later line that follows a blank line and reads
/// `<METHOD> <target> HTTP/1.1`. A body that happens to hold such a line
/// after a blank line is counted too, which errs towards seeing more
/// requests, not fewer.
fn request_lines(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split("\r\n");
    let Some(first) = lines.next().filter(|first| !first.is_empty()) else {
        return Vec::new();
    };
    let mut found = vec![first.to_owned()];
    let mut after_blank = false;
    for line in lines {
        if after_blank && is_request_line(line) {
            found.push(line.to_owned());
        }
        after_blank = line.is_empty();
    }
    found
}

/// Whether `line` reads `<METHOD> <target> HTTP/1.1`.
fn is_request_line(line: &str) -> bool {
    let mut parts = line.split(' ');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(method), Some(target), Some("HTTP/1.1"), None)
            if !method.is_empty()
                && method.bytes().all(|b| b.is_ascii_uppercase())
                && !target.is_empty()
    )
}

/// Copies both directions between `client` and a new connection to
/// `upstream`, recording the client's bytes in the shared stream and in
/// `connection`.
fn relay(
    client: TcpStream,
    upstream: SocketAddr,
    seen: &Arc<Seen>,
    connection: &Arc<Mutex<Vec<u8>>>,
) {
    let Ok(server) = TcpStream::connect(upstream) else {
        let _ = client.shutdown(Shutdown::Both);
        return;
    };
    let (Ok(mut client_read), Ok(mut server_write)) = (client.try_clone(), server.try_clone())
    else {
        return;
    };
    let seen = Arc::clone(seen);
    let connection = Arc::clone(connection);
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
                    connection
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
