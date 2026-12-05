//! A relay on a Unix socket between the controller and the signer's
//! administration socket, for the Step 3b-1 review tests (S01, S04, S06,
//! S32). It forwards every request unchanged unless a rule matches the
//! request line: a rule can drop the connection without an answer (a
//! transient failure with the signer's boot identifier unchanged), rewrite
//! the JSON body of the signer's answer, answer in the signer's place
//! with a fixed status and body, or hold the request for a while before
//! forwarding it (a signer that is slow to answer).

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

type Rewrite = Box<dyn Fn(&mut Value) + Send>;

enum Action {
    Drop,
    Rewrite(Rewrite),
    /// Answer with this status and JSON body; the request is not forwarded.
    Answer(u16, Vec<u8>),
    /// Hold the request this long, then forward it unchanged.
    Stall(Duration),
}

struct Rule {
    /// Matched against the request line, e.g. `POST /v1/keys/<pk>/disable`.
    pattern: String,
    action: Action,
    /// How many matching requests pass untouched before the rule applies.
    skip: usize,
    /// How many more requests the rule applies to.
    remaining: usize,
}

#[derive(Default)]
struct Shared {
    rules: Vec<Rule>,
    /// Every request line seen, in order.
    seen: Vec<String>,
}

/// A running relay; dropped, it stops.
pub(crate) struct Relay {
    pub(crate) path: PathBuf,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Relay {
    /// Listens on `path` and forwards to `upstream`.
    pub(crate) fn start(path: PathBuf, upstream: PathBuf) -> Self {
        let listener = UnixListener::bind(&path).expect("bind relay");
        listener.set_nonblocking(true).expect("nonblocking relay");
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let shared = Arc::clone(&shared);
                            let upstream = upstream.clone();
                            std::thread::spawn(move || serve(stream, &upstream, &shared));
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => return,
                    }
                }
            })
        };
        Self {
            path,
            shared,
            stop,
            thread: Some(thread),
        }
    }

    /// Drops the next `times` requests whose request line contains
    /// `pattern`, closing the connection without an answer.
    pub(crate) fn drop_next(&self, pattern: &str, times: usize) {
        self.lock().rules.push(Rule {
            pattern: pattern.to_owned(),
            action: Action::Drop,
            skip: 0,
            remaining: times,
        });
    }

    /// Rewrites the JSON answer body of the next `times` requests whose
    /// request line contains `pattern`.
    pub(crate) fn rewrite_next(
        &self,
        pattern: &str,
        times: usize,
        rewrite: impl Fn(&mut Value) + Send + 'static,
    ) {
        self.lock().rules.push(Rule {
            pattern: pattern.to_owned(),
            action: Action::Rewrite(Box::new(rewrite)),
            skip: 0,
            remaining: times,
        });
    }

    /// Rewrites the JSON answer body of the `nth` (1-based) next request
    /// whose request line contains `pattern`, and no other.
    pub(crate) fn rewrite_nth(
        &self,
        pattern: &str,
        nth: usize,
        rewrite: impl Fn(&mut Value) + Send + 'static,
    ) {
        self.lock().rules.push(Rule {
            pattern: pattern.to_owned(),
            action: Action::Rewrite(Box::new(rewrite)),
            skip: nth.saturating_sub(1),
            remaining: 1,
        });
    }

    /// Answers the next `times` requests whose request line contains
    /// `pattern` with `status` and the JSON `body`, without forwarding them
    /// to the signer.
    pub(crate) fn answer_next(&self, pattern: &str, times: usize, status: u16, body: &Value) {
        self.lock().rules.push(Rule {
            pattern: pattern.to_owned(),
            action: Action::Answer(status, serde_json::to_vec(body).expect("encode")),
            skip: 0,
            remaining: times,
        });
    }

    /// Holds each of the next `times` requests whose request line contains
    /// `pattern` for `hold`, then forwards it unchanged: a signer that
    /// answers, slowly.
    pub(crate) fn stall_next(&self, pattern: &str, times: usize, hold: Duration) {
        self.lock().rules.push(Rule {
            pattern: pattern.to_owned(),
            action: Action::Stall(hold),
            skip: 0,
            remaining: times,
        });
    }

    /// Removes every rule.
    pub(crate) fn clear(&self) {
        self.lock().rules.clear();
    }

    /// How many request lines seen so far contain `pattern`.
    pub(crate) fn count(&self, pattern: &str) -> usize {
        self.lock()
            .seen
            .iter()
            .filter(|line| line.contains(pattern))
            .count()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Reads one HTTP message (head and `Content-Length` body) from `stream`.
fn read_message(stream: &mut UnixStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some((head, buf[head_end..head_end + length].to_vec()))
}

fn serve(mut client: UnixStream, upstream: &Path, shared: &Mutex<Shared>) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(10)));
    let Some((head, body)) = read_message(&mut client) else {
        return;
    };
    let line = head.lines().next().unwrap_or_default().to_owned();
    let mut answer = None;
    let mut hold = None;
    let action = {
        let mut guard = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.seen.push(line.clone());
        let mut found = None;
        for (index, rule) in guard.rules.iter_mut().enumerate() {
            if rule.remaining == 0 || !line.contains(&rule.pattern) {
                continue;
            }
            if rule.skip > 0 {
                rule.skip -= 1;
                continue;
            }
            found = Some(index);
            break;
        }
        found.map(|index| {
            let rule = &mut guard.rules[index];
            rule.remaining -= 1;
            match &rule.action {
                Action::Drop => None,
                Action::Rewrite(_) => Some(index),
                Action::Stall(duration) => {
                    hold = Some(*duration);
                    Some(index)
                }
                Action::Answer(status, body) => {
                    let head = format!(
                        "HTTP/1.1 {status} Relay\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut response = head.into_bytes();
                    response.extend_from_slice(body);
                    answer = Some(response);
                    None
                }
            }
        })
    };
    if let Some(response) = answer {
        let _ = client.write_all(&response);
        return;
    }
    if action == Some(None) {
        return;
    }
    if let Some(hold) = hold {
        std::thread::sleep(hold);
    }
    let Ok(mut up) = UnixStream::connect(upstream) else {
        return;
    };
    let _ = up.set_read_timeout(Some(Duration::from_secs(10)));
    let mut request = head.into_bytes();
    request.extend_from_slice(&body);
    if up.write_all(&request).is_err() {
        return;
    }
    let Some((resp_head, mut resp_body)) = read_message(&mut up) else {
        return;
    };
    if let Some(Some(index)) = action {
        let guard = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(rule), Ok(mut value)) = (
            guard.rules.get(index),
            serde_json::from_slice::<Value>(&resp_body),
        ) {
            if let Action::Rewrite(rewrite) = &rule.action {
                rewrite(&mut value);
                resp_body = serde_json::to_vec(&value).expect("encode");
            }
        }
    }
    let mut out = String::new();
    for line in resp_head.split("\r\n").filter(|l| !l.is_empty()) {
        if line
            .split_once(':')
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    let _ = write!(out, "Content-Length: {}\r\n\r\n", resp_body.len());
    let mut response = out.into_bytes();
    response.extend_from_slice(&resp_body);
    let _ = client.write_all(&response);
}
