//! A scripted lease socket: a small HTTP/1.1 server on a Unix socket that
//! answers each connection with the next scripted step and records every
//! request it received, with the time on a shared [`ManualClock`].
//!
//! Shared with `stratum-report`'s tests through `#[path]`.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::allow_attributes,
    reason = "shared by several test crates, each using a different subset"
)]

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use stratum_node_sdk::clock::{Clock, ManualClock};

/// One scripted reaction to a connection.
#[derive(Debug, Clone)]
pub enum Step {
    /// Answer with this status, these headers and this body.
    Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    /// Read the request, then close without answering.
    Close,
}

impl Step {
    /// An answer with no extra header.
    pub fn status(status: u16, body: &[u8]) -> Self {
        Self::Answer {
            status,
            headers: Vec::new(),
            body: body.to_vec(),
        }
    }

    /// A JSON error answer `{"error":{"code","message"}}`.
    pub fn error(status: u16, code: &str) -> Self {
        Self::status(
            status,
            format!(r#"{{"error":{{"code":"{code}","message":"scripted"}}}}"#).as_bytes(),
        )
    }

    /// Adds a header.
    #[must_use]
    pub fn with_header(self, name: &str, value: &str) -> Self {
        match self {
            Self::Answer {
                status,
                mut headers,
                body,
            } => {
                headers.push((name.to_owned(), value.to_owned()));
                Self::Answer {
                    status,
                    headers,
                    body,
                }
            }
            Self::Close => Self::Close,
        }
    }
}

/// A request as the server read it.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The clock's reading when the request arrived.
    pub at: Duration,
}

impl Recorded {
    /// The first value of a header, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Function deciding the answer from the request, for servers that model a
/// pod rather than follow a fixed script.
pub type Responder = Box<dyn FnMut(&Recorded) -> Step + Send>;

/// The server. Stops when dropped.
pub struct ScriptedLeaseSocket {
    path: PathBuf,
    recorded: Arc<Mutex<Vec<Recorded>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl ScriptedLeaseSocket {
    /// Serves `script` in order; once it runs out, every connection is
    /// closed unanswered.
    pub fn start(clock: &ManualClock, script: Vec<Step>) -> Self {
        let mut script: VecDeque<Step> = script.into();
        Self::with_responder(
            clock,
            Box::new(move |_| script.pop_front().unwrap_or(Step::Close)),
        )
    }

    /// Serves answers chosen by `responder`.
    pub fn with_responder(clock: &ManualClock, mut responder: Responder) -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("pod.sock");
        let listener = UnixListener::bind(&path).expect("bind the scripted socket");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let log = Arc::clone(&recorded);
            let stop = Arc::clone(&stop);
            let clock = clock.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let Some(mut request) = read_request(&mut stream) else {
                        continue;
                    };
                    request.at = clock.now();
                    let reaction = responder(&request);
                    log.lock().expect("record").push(request);
                    if let Step::Answer {
                        status,
                        headers,
                        body,
                    } = reaction
                    {
                        let mut head = format!("HTTP/1.1 {status} Scripted\r\n");
                        for (name, value) in &headers {
                            let _ = write!(head, "{name}: {value}\r\n");
                        }
                        let _ = write!(
                            head,
                            "Content-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&body);
                    }
                }
            })
        };
        Self {
            path,
            recorded,
            stop,
            thread: Some(thread),
            _dir: dir,
        }
    }

    /// The socket path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory holding the socket (a `--lease-dir`).
    pub fn dir(&self) -> &Path {
        self.path.parent().expect("socket in a directory")
    }

    /// Every request so far.
    pub fn recorded(&self) -> Vec<Recorded> {
        self.recorded.lock().expect("record").clone()
    }
}

impl Drop for ScriptedLeaseSocket {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Reads one request head and its `Content-Length` body.
fn read_request(stream: &mut UnixStream) -> Option<Recorded> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_len = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8(buf[..head_len - 4].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_len..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(length);
    Some(Recorded {
        method,
        target,
        headers,
        body,
        at: Duration::ZERO,
    })
}
