//! A resident server: one long-lived stdio MCP child shared by every client.
//!
//! The child is started on first use (and warmed at start-up), initialised by
//! the hub exactly once, and restarted after it dies. Requests from many HTTP
//! clients are multiplexed over its stdin and stdout by rewriting JSON-RPC
//! ids (see [`crate::rpc::Pending`]).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::config::{Limits, Server};
use crate::proc::{self, SpawnError};
use crate::rpc::{self, Pending};

/// The protocol version the hub speaks to its children.
const HUB_PROTOCOL_VERSION: &str = "2025-06-18";
/// First delay after a failed start; each further failure doubles it.
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// Longest delay between start attempts.
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Requests queued for a child's stdin beyond which a sender waits.
const WRITE_QUEUE: usize = 64;
/// Consecutive request timeouts after which the child is judged stuck and
/// restarted.
const STUCK_AFTER: u32 = 3;
/// Read buffer for a child's stdout.
const READ_BUFFER: usize = 64 * 1024;

/// The class of the last failure of a server, for `/healthz`. Fixed words:
/// nothing from a child, a request or the environment can appear in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorClass {
    /// The operating system refused to start the command.
    SpawnFailed,
    /// The `env_file` failed its checks at start.
    EnvFile,
    /// The child answered `initialize` with an error or closed its output.
    InitFailed,
    /// The child did not answer `initialize` in time.
    InitTimeout,
    /// The child wrote a line longer than `max_line_bytes`.
    LineTooLong,
    /// The child ended without being asked to.
    Exited,
    /// The child's stdin stopped accepting data.
    WriteFailed,
    /// The child timed out on several requests in a row.
    Stuck,
}

impl ErrorClass {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::SpawnFailed => "spawn_failed",
            Self::EnvFile => "env_file",
            Self::InitFailed => "init_failed",
            Self::InitTimeout => "init_timeout",
            Self::LineTooLong => "line_too_long",
            Self::Exited => "exited",
            Self::WriteFailed => "write_failed",
            Self::Stuck => "stuck",
        }
    }
}

/// Why a request to a resident server did not get an answer. Each variant
/// has one fixed message for the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The child could not be started, or is in back-off after failing to.
    Unavailable,
    /// The child did not answer within the request's time.
    Timeout,
    /// The child ended before it answered.
    ChildGone,
}

impl Failure {
    /// The text a client sees.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "server unavailable",
            Self::Timeout => "server timed out",
            Self::ChildGone => "server exited before replying",
        }
    }
}

/// How one call to a child ended without an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallError {
    /// Nothing reached the child, so the request may be sent again.
    NotSent,
    /// The child ended after the request was queued.
    Gone,
    /// The deadline passed.
    TimedOut,
}

/// What the hub reports about a server and what its tasks update.
#[derive(Debug, Default)]
struct Health {
    restarts: AtomicU64,
    last_error: Mutex<Option<ErrorClass>>,
}

impl Health {
    fn record(&self, class: ErrorClass) {
        *self.last_error.lock().expect("health lock poisoned") = Some(class);
    }

    fn last(&self) -> Option<ErrorClass> {
        *self.last_error.lock().expect("health lock poisoned")
    }
}

/// The flags the tasks around one child share.
#[derive(Debug)]
struct Signals {
    /// False once the child, or its output, is gone.
    alive: AtomicBool,
    /// Asks the supervisor to stop the child.
    stop: Notify,
}

/// One live, initialised child.
#[derive(Debug)]
struct Running {
    signals: Arc<Signals>,
    writer: mpsc::Sender<Vec<u8>>,
    pending: Pending,
    init_result: OnceLock<Value>,
    timeouts_in_a_row: AtomicU32,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

impl Running {
    fn is_alive(&self) -> bool {
        self.signals.alive.load(Ordering::Acquire)
    }

    /// Sends a request under a fresh hub id and waits for its answer.
    async fn call(&self, msg: Value, deadline: Instant) -> Result<Value, CallError> {
        let (id, answer) = self.pending.register();
        // Checked after registering: a child that dies from here on drops
        // this waiter's sender when it clears the table.
        if !self.is_alive() {
            self.pending.cancel(id);
            return Err(CallError::NotSent);
        }
        let line = encode(&rpc::with_id(msg, id));
        match tokio::time::timeout_at(deadline, self.writer.send(line)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                self.pending.cancel(id);
                return Err(CallError::NotSent);
            }
            Err(_) => {
                self.pending.cancel(id);
                return Err(CallError::TimedOut);
            }
        }
        match tokio::time::timeout_at(deadline, answer).await {
            Ok(Ok(reply)) => {
                self.timeouts_in_a_row.store(0, Ordering::Relaxed);
                Ok(reply)
            }
            Ok(Err(_)) => Err(CallError::Gone),
            Err(_) => {
                self.pending.cancel(id);
                Err(CallError::TimedOut)
            }
        }
    }

    /// Queues a message that expects no answer.
    async fn notify(&self, msg: &Value, deadline: Instant) -> Result<(), CallError> {
        if !self.is_alive() {
            return Err(CallError::NotSent);
        }
        match tokio::time::timeout_at(deadline, self.writer.send(encode(msg))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(CallError::NotSent),
            Err(_) => Err(CallError::TimedOut),
        }
    }
}

fn failure(error: CallError) -> Failure {
    match error {
        CallError::NotSent | CallError::Gone => Failure::ChildGone,
        CallError::TimedOut => Failure::Timeout,
    }
}

fn encode(msg: &Value) -> Vec<u8> {
    let mut line = serde_json::to_vec(msg).expect("a JSON value always serialises");
    line.push(b'\n');
    line
}

/// The state a start or restart needs, behind the one lock that serialises
/// starts.
#[derive(Debug, Default)]
struct Slot {
    running: Option<Arc<Running>>,
    /// Consecutive failed starts.
    failures: u32,
    /// No start is attempted before this.
    retry_at: Option<Instant>,
    /// A child has been started before, so the next start is a restart.
    started_before: bool,
}

/// A configured resident server.
#[derive(Debug)]
pub(crate) struct Resident {
    server: Server,
    limits: Limits,
    slot: tokio::sync::Mutex<Slot>,
    in_flight: Arc<Semaphore>,
    health: Arc<Health>,
    /// Set at shutdown: no child is started after it, and one being started
    /// is abandoned.
    closed: watch::Sender<bool>,
}

impl Resident {
    pub(crate) fn new(server: Server, limits: Limits) -> Self {
        let in_flight = Arc::new(Semaphore::new(limits.max_in_flight));
        Self {
            server,
            limits,
            slot: tokio::sync::Mutex::new(Slot::default()),
            in_flight,
            health: Arc::new(Health::default()),
            closed: watch::channel(false).0,
        }
    }

    /// A place among the requests in flight, or `None` when they are all
    /// taken.
    pub(crate) fn try_admit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.in_flight).try_acquire_owned().ok()
    }

    /// Starts the child now, so the first request does not pay for it.
    pub(crate) async fn warm_up(&self) {
        let deadline = Instant::now() + self.limits.init_timeout() + Duration::from_secs(1);
        // A failure is recorded in the health and retried on first use.
        let _ = self.ensure(deadline).await;
    }

    /// The child's `initialize` result.
    pub(crate) async fn initialize_result(&self, deadline: Instant) -> Result<Value, Failure> {
        let running = self.ensure(deadline).await?;
        Ok(running.init_result.get().cloned().unwrap_or(Value::Null))
    }

    /// Forwards a notification.
    pub(crate) async fn notify(&self, msg: &Value, deadline: Instant) -> Result<(), Failure> {
        let running = self.ensure(deadline).await?;
        running.notify(msg, deadline).await.map_err(failure)
    }

    /// Forwards a request and returns the child's raw reply, which carries
    /// the hub's id; the caller restores the client's.
    ///
    /// A request that never reached a child that has just died is sent once
    /// more to its replacement.
    pub(crate) async fn request(&self, msg: Value, deadline: Instant) -> Result<Value, Failure> {
        for attempt in 0..2 {
            let running = self.ensure(deadline).await?;
            match running.call(msg.clone(), deadline).await {
                Ok(reply) => return Ok(reply),
                Err(CallError::NotSent) if attempt == 0 => {}
                Err(CallError::TimedOut) => {
                    let silent = running.timeouts_in_a_row.fetch_add(1, Ordering::Relaxed) + 1;
                    if silent >= STUCK_AFTER {
                        self.health.record(ErrorClass::Stuck);
                        running.signals.stop.notify_one();
                    }
                    return Err(Failure::Timeout);
                }
                Err(error) => return Err(failure(error)),
            }
        }
        Err(Failure::ChildGone)
    }

    /// The running, initialised child, starting it if need be. The slot lock
    /// is held across the start, so concurrent first requests share one child.
    async fn ensure(&self, deadline: Instant) -> Result<Arc<Running>, Failure> {
        let mut slot = tokio::time::timeout_at(deadline, self.slot.lock())
            .await
            .map_err(|_| Failure::Timeout)?;
        if let Some(running) = &slot.running {
            if running.is_alive() {
                return Ok(Arc::clone(running));
            }
            tracing::warn!(server = %self.server.name, "child is gone");
        }
        if let Some(dead) = slot.running.take() {
            reap(&dead).await;
        }
        if *self.closed.borrow() {
            return Err(Failure::Unavailable);
        }
        if slot.retry_at.is_some_and(|at| at > Instant::now()) {
            return Err(Failure::Unavailable);
        }
        if slot.started_before {
            self.health.restarts.fetch_add(1, Ordering::Relaxed);
        }
        slot.started_before = true;
        match self.start().await {
            Ok(running) => {
                slot.failures = 0;
                slot.retry_at = None;
                slot.running = Some(Arc::clone(&running));
                Ok(running)
            }
            Err(class) => {
                self.health.record(class);
                slot.failures = slot.failures.saturating_add(1);
                let shift = slot.failures.saturating_sub(1).min(16);
                let delay = BACKOFF_BASE
                    .checked_mul(1 << shift)
                    .unwrap_or(BACKOFF_MAX)
                    .min(BACKOFF_MAX);
                slot.retry_at = Some(Instant::now() + delay);
                tracing::warn!(
                    server = %self.server.name,
                    error_class = class.as_str(),
                    retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                    "start failed"
                );
                Err(Failure::Unavailable)
            }
        }
    }

    /// Spawns the child and runs the hub's own `initialize` handshake.
    async fn start(&self) -> Result<Arc<Running>, ErrorClass> {
        let spawned = proc::spawn(&self.server).map_err(|e| match e {
            SpawnError::EnvFile(_) => ErrorClass::EnvFile,
            SpawnError::Os(_) => ErrorClass::SpawnFailed,
        })?;
        tracing::info!(server = %self.server.name, pid = spawned.pid, "child started");

        let signals = Arc::new(Signals {
            alive: AtomicBool::new(true),
            stop: Notify::new(),
        });
        let (writer, queue) = mpsc::channel(WRITE_QUEUE);
        let running = Arc::new(Running {
            signals: Arc::clone(&signals),
            writer,
            pending: Pending::default(),
            init_result: OnceLock::new(),
            timeouts_in_a_row: AtomicU32::new(0),
            supervisor: Mutex::new(None),
        });

        tokio::spawn(write_loop(spawned.stdin, queue, Arc::clone(&signals), {
            let health = Arc::clone(&self.health);
            move || health.record(ErrorClass::WriteFailed)
        }));
        tokio::spawn(read_loop(
            spawned.stdout,
            Arc::clone(&running),
            self.limits.max_line_bytes,
            Arc::clone(&self.health),
            self.server.name.clone(),
        ));
        let supervisor = tokio::spawn(supervise(
            spawned.child,
            spawned.pid,
            Arc::clone(&running),
            self.limits.stop_grace(),
            Arc::clone(&self.health),
            self.server.name.clone(),
        ));
        *running.supervisor.lock().expect("supervisor lock poisoned") = Some(supervisor);

        let init = json!({
            "jsonrpc": "2.0",
            "method": "initialize",
            "params": {
                "protocolVersion": HUB_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "stratum-hub", "version": env!("CARGO_PKG_VERSION")}
            }
        });
        let deadline = Instant::now() + self.limits.init_timeout();
        let mut closed = self.closed.subscribe();
        let handshake = tokio::select! {
            reply = running.call(init, deadline) => Some(reply),
            _ = closed.wait_for(|closed| *closed) => None,
        };
        let outcome = match handshake {
            Some(Ok(reply)) => match reply.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(ErrorClass::InitFailed),
            },
            Some(Err(CallError::TimedOut)) => Err(ErrorClass::InitTimeout),
            Some(Err(_)) | None => Err(ErrorClass::InitFailed),
        };
        let result = match outcome {
            Ok(result) => result,
            Err(class) => {
                running.signals.stop.notify_one();
                reap(&running).await;
                return Err(class);
            }
        };
        let initialised = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        if running.notify(&initialised, deadline).await.is_err() {
            running.signals.stop.notify_one();
            reap(&running).await;
            return Err(ErrorClass::InitFailed);
        }
        let _ = running.init_result.set(result);
        tracing::info!(server = %self.server.name, "child initialised");
        Ok(running)
    }

    /// The server's state for `/healthz`: no command, no environment, no
    /// text from the child.
    pub(crate) fn health_json(&self) -> Value {
        // The lock is held while a start is in progress; the child is not
        // usable yet.
        let running = self
            .slot
            .try_lock()
            .is_ok_and(|slot| slot.running.as_ref().is_some_and(|r| r.is_alive()));
        json!({
            "name": self.server.name,
            "kind": "resident",
            "running": running,
            "restarts": self.health.restarts.load(Ordering::Relaxed),
            "last_error": self.health.last().map(ErrorClass::as_str),
        })
    }

    /// Stops the child and waits for its supervisor, so no process outlives
    /// the call.
    pub(crate) async fn shutdown(&self) {
        self.closed.send_replace(true);
        let running = self.slot.lock().await.running.take();
        if let Some(running) = running {
            running.signals.stop.notify_one();
            reap(&running).await;
        }
    }
}

/// Waits for a stopped child's supervisor to finish.
async fn reap(running: &Running) {
    let handle = running
        .supervisor
        .lock()
        .expect("supervisor lock poisoned")
        .take();
    if let Some(handle) = handle {
        // The supervisor bounds its own waits; this guards a hung runtime.
        let _ = tokio::time::timeout(Duration::from_secs(30), handle).await;
    }
}

/// Owns the child: waits for it to end, or stops it on request, and always
/// sweeps its process group.
async fn supervise(
    mut child: tokio::process::Child,
    pid: u32,
    running: Arc<Running>,
    grace: Duration,
    health: Arc<Health>,
    name: String,
) {
    tokio::select! {
        status = child.wait() => {
            // Ended by itself, or by a signal from elsewhere.
            health.record(ErrorClass::Exited);
            tracing::warn!(
                server = %name,
                exit_ok = status.is_ok_and(|s| s.success()),
                "child ended"
            );
            proc::signal_group(pid, rustix::process::Signal::KILL);
        }
        () = running.signals.stop.notified() => {
            // The child's stdin closes when the writer task ends; killing the
            // group is the stop here, as a resident child has no session to
            // finish.
            proc::signal_group(pid, rustix::process::Signal::TERM);
            proc::stop(&mut child, pid, grace).await;
        }
    }
    running.signals.alive.store(false, Ordering::Release);
    running.pending.fail_all();
}

/// Writes queued lines to the child's stdin, whole, in order. Being the only
/// writer, and never cancelled mid-line, it cannot leave half a message in
/// the pipe the way a timed-out request writing for itself could.
async fn write_loop(
    mut stdin: ChildStdin,
    mut queue: mpsc::Receiver<Vec<u8>>,
    signals: Arc<Signals>,
    on_failure: impl FnOnce(),
) {
    while let Some(line) = queue.recv().await {
        let written = async {
            stdin.write_all(&line).await?;
            stdin.flush().await
        }
        .await;
        if written.is_err() {
            on_failure();
            signals.alive.store(false, Ordering::Release);
            signals.stop.notify_one();
            return;
        }
    }
}

/// Routes each line the child writes: answers to their waiters, requests the
/// child makes of its client refused, notifications dropped.
async fn read_loop(
    stdout: ChildStdout,
    running: Arc<Running>,
    max_line: usize,
    health: Arc<Health>,
    name: String,
) {
    let mut reader = BufReader::with_capacity(READ_BUFFER, stdout);
    let mut line = Vec::new();
    loop {
        match read_bounded_line(&mut reader, &mut line, max_line).await {
            Ok(Line::Complete) => route(&running, &line, &name),
            Ok(Line::Eof) | Err(_) => break,
            Ok(Line::TooLong) => {
                health.record(ErrorClass::LineTooLong);
                tracing::warn!(server = %name, limit = max_line, "child line over the limit");
                break;
            }
        }
    }
    running.signals.alive.store(false, Ordering::Release);
    running.pending.fail_all();
    running.signals.stop.notify_one();
}

fn route(running: &Running, line: &[u8], name: &str) {
    let Ok(msg) = serde_json::from_slice::<Value>(line.trim_ascii()) else {
        tracing::debug!(server = %name, bytes = line.len(), "non-JSON line from child dropped");
        return;
    };
    if let Some(id) = rpc::response_id(&msg) {
        running.pending.complete(id, msg);
        return;
    }
    let has_id = msg.get("id").is_some_and(|id| !id.is_null());
    if msg.get("method").is_some() && has_id {
        // A shared child has no single client to ask.
        let reply = rpc::error_response(
            &msg["id"],
            -32601,
            "this hub does not route server-initiated requests",
        );
        // A full queue means the child is not reading; dropping the refusal
        // is the right answer to it.
        let _ = running.writer.try_send(encode(&reply));
    }
}

/// How [`read_bounded_line`] ended.
#[derive(Debug, PartialEq, Eq)]
enum Line {
    /// A line, without its newline, is in the buffer.
    Complete,
    /// The input ended with nothing more to read.
    Eof,
    /// The line passed the limit; the buffer holds a partial line.
    TooLong,
}

/// Reads one `\n`-terminated line of at most `max` bytes into `buf`, which it
/// clears first. Unlike `read_line`, it never holds more than `max` bytes of
/// a line, however long the line is.
async fn read_bounded_line<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<Line>
where
    R: AsyncBufRead + Unpin,
{
    buf.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(if buf.is_empty() {
                Line::Eof
            } else {
                Line::Complete
            });
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.unwrap_or(available.len());
        if buf.len() + take > max {
            return Ok(Line::TooLong);
        }
        buf.extend_from_slice(&available[..take]);
        reader.consume(newline.map_or(take, |n| n + 1));
        if newline.is_some() {
            return Ok(Line::Complete);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines(input: &[u8], max: usize) -> Vec<(Line, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(4, input);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            let line = read_bounded_line(&mut reader, &mut buf, max)
                .await
                .expect("in-memory read");
            let done = line != Line::Complete;
            out.push((line, buf.clone()));
            if done {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn lines_are_split_across_small_buffers() {
        let out = lines(b"alpha\nbe\n\ngamma", 64).await;
        let got: Vec<&[u8]> = out.iter().map(|(_, b)| b.as_slice()).collect();
        assert_eq!(got, [&b"alpha"[..], b"be", b"", b"gamma", b""]);
        assert_eq!(out.last().expect("last").0, Line::Eof);
    }

    #[tokio::test]
    async fn a_line_over_the_limit_is_refused_without_reading_it_all() {
        let mut input = vec![b'x'; 10_000];
        input.push(b'\n');
        let out = lines(&input, 100).await;
        assert_eq!(out.len(), 1, "stops at the first oversized line");
        assert_eq!(out[0].0, Line::TooLong);
        assert!(out[0].1.len() <= 100, "never buffers past the limit");
    }

    #[tokio::test]
    async fn a_line_exactly_at_the_limit_is_accepted() {
        let out = lines(b"abcd\n", 4).await;
        assert_eq!(out[0], (Line::Complete, b"abcd".to_vec()));
    }

    #[test]
    fn failures_have_fixed_text() {
        for failure in [Failure::Unavailable, Failure::Timeout, Failure::ChildGone] {
            assert_ne!(failure.message(), "", "{failure:?}");
        }
    }
}
