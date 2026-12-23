//! A resident server: one long-lived stdio MCP child shared by every client.
//!
//! The child is started on first use (and warmed at start-up), initialised by
//! the hub exactly once, and restarted after it dies. Requests from many HTTP
//! clients are multiplexed over its stdin and stdout by rewriting JSON-RPC
//! ids (see [`crate::rpc::Pending`]).
//!
//! Nothing a caller does can cancel the child's start, orphan a child or
//! restart the child for the others: a start runs in a task of its own whose
//! outcome is published through the slot, a request that is abandoned is
//! cancelled in the child under the hub's own id, and a run of timeouts
//! restarts the child only if it also fails a ping of the hub's.

use std::path::PathBuf;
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
/// First delay after a failed start or an early death; each further failure
/// doubles it.
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// Longest delay between start attempts.
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Requests queued for a child's stdin beyond which a sender waits.
const WRITE_QUEUE: usize = 64;
/// Consecutive request timeouts after which the hub pings the child to find
/// out whether it is stuck.
const STUCK_AFTER: u32 = 3;
/// Longest the hub waits for the answer to its own `ping` (never more than
/// the request timeout).
const PING_DEADLINE: Duration = Duration::from_secs(5);
/// Longest an abandoned request's cancellation waits for room in the child's
/// queue.
const CANCEL_SEND_WAIT: Duration = Duration::from_secs(2);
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
    /// The child timed out on several requests and then on a ping.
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
    /// Asks the writer to close the child's stdin: the first step of a stop.
    close_stdin: Notify,
    /// When the child, or its output, was first seen gone.
    ended_at: OnceLock<Instant>,
}

impl Signals {
    /// Notes that the child is gone, and when.
    fn mark_dead(&self) {
        let _ = self.ended_at.set(Instant::now());
        self.alive.store(false, Ordering::Release);
    }
}

/// One live, initialised child.
#[derive(Debug)]
struct Running {
    signals: Arc<Signals>,
    writer: mpsc::Sender<Vec<u8>>,
    pending: Pending,
    init_result: OnceLock<Value>,
    timeouts_in_a_row: AtomicU32,
    /// A liveness probe is running; one at a time is enough.
    probing: AtomicBool,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

/// Cleans up after one request to the child, however the request ends: the
/// future finishing, timing out, or being dropped because the client left.
///
/// An abandoned request is told to the child as `notifications/cancelled`
/// under the hub's own id, which the hub owns, so one caller can never name
/// another's request. The in-flight permit lives until that is sent, so the
/// bound on work held by the child still holds for abandoned requests.
#[derive(Debug)]
struct CallGuard<'a> {
    running: &'a Running,
    id: u64,
    /// The request is in the child's queue.
    sent: bool,
    /// The request ended some other way than abandonment.
    finished: bool,
    permit: &'a mut Option<OwnedSemaphorePermit>,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        self.running.pending.cancel(self.id);
        if !self.sent || self.finished || !self.running.is_alive() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let permit = self.permit.take();
        let writer = self.running.writer.clone();
        let line = encode(&cancellation(self.id));
        runtime.spawn(async move {
            let _ = tokio::time::timeout(CANCEL_SEND_WAIT, writer.send(line)).await;
            drop(permit);
        });
    }
}

/// `notifications/cancelled` for the hub's own request `id`.
fn cancellation(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id, "reason": "the hub abandoned the request"}
    })
}

impl Running {
    fn is_alive(&self) -> bool {
        self.signals.alive.load(Ordering::Acquire)
    }

    /// Sends a request under a fresh hub id (set in `msg`) and waits for its
    /// answer. `permit` is the caller's in-flight place: it is handed to the
    /// task that cancels the request if the request is abandoned.
    async fn call(
        &self,
        msg: &mut Value,
        deadline: Instant,
        permit: &mut Option<OwnedSemaphorePermit>,
    ) -> Result<Value, CallError> {
        let (id, answer) = self.pending.register();
        let mut guard = CallGuard {
            running: self,
            id,
            sent: false,
            finished: false,
            permit,
        };
        // Checked after registering: a child that dies from here on drops
        // this waiter's sender when it clears the table.
        if !self.is_alive() {
            guard.finished = true;
            return Err(CallError::NotSent);
        }
        rpc::set_id(msg, id);
        let line = encode(msg);
        match tokio::time::timeout_at(deadline, self.writer.send(line)).await {
            Ok(Ok(())) => guard.sent = true,
            Ok(Err(_)) => {
                guard.finished = true;
                return Err(CallError::NotSent);
            }
            Err(_) => {
                guard.finished = true;
                return Err(CallError::TimedOut);
            }
        }
        match tokio::time::timeout_at(deadline, answer).await {
            Ok(Ok(reply)) => {
                guard.finished = true;
                self.timeouts_in_a_row.store(0, Ordering::Relaxed);
                Ok(reply)
            }
            Ok(Err(_)) => {
                guard.finished = true;
                Err(CallError::Gone)
            }
            // The guard cancels it in the child.
            Err(_) => Err(CallError::TimedOut),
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

/// How a start ended, for everyone waiting on it.
type StartOutcome = Result<Arc<Running>, ErrorClass>;

/// A start in progress. It runs in a task of its own, so a caller that stops
/// waiting cannot cancel it and leave a child nobody owns.
#[derive(Debug)]
struct Starting {
    done: watch::Receiver<Option<StartOutcome>>,
    task: JoinHandle<()>,
}

/// The state a start or restart needs, behind the one lock that serialises
/// starts.
#[derive(Debug, Default)]
struct Slot {
    running: Option<Arc<Running>>,
    /// The start in progress, if any: later requests join it.
    starting: Option<Starting>,
    /// When the running child finished its handshake.
    up_since: Option<Instant>,
    /// Consecutive failed starts and early deaths.
    failures: u32,
    /// No start is attempted before this.
    retry_at: Option<Instant>,
    /// A child has been started before, so the next start is a restart.
    started_before: bool,
}

/// The delay after `failures` consecutive failures.
fn backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    BACKOFF_BASE
        .checked_mul(1 << shift)
        .unwrap_or(BACKOFF_MAX)
        .min(BACKOFF_MAX)
}

/// A configured resident server.
#[derive(Debug)]
pub(crate) struct Resident {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    server: Server,
    limits: Limits,
    state_dir: Option<PathBuf>,
    slot: tokio::sync::Mutex<Slot>,
    in_flight: Arc<Semaphore>,
    health: Arc<Health>,
    /// Set at shutdown: no child is started after it, and one being started
    /// is abandoned.
    closed: watch::Sender<bool>,
}

impl Resident {
    pub(crate) fn new(server: Server, limits: Limits, state_dir: Option<PathBuf>) -> Self {
        let in_flight = Arc::new(Semaphore::new(limits.max_in_flight));
        Self {
            inner: Arc::new(Inner {
                server,
                limits,
                state_dir,
                slot: tokio::sync::Mutex::new(Slot::default()),
                in_flight,
                health: Arc::new(Health::default()),
                closed: watch::channel(false).0,
            }),
        }
    }

    /// A place among the requests in flight, or `None` when they are all
    /// taken.
    pub(crate) fn try_admit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.inner.in_flight).try_acquire_owned().ok()
    }

    /// Starts the child now, so the first request does not pay for it.
    pub(crate) async fn warm_up(&self) {
        let deadline = Instant::now() + self.inner.limits.init_timeout() + Duration::from_secs(1);
        // A failure is recorded in the health and retried on first use.
        let _ = self.inner.ensure(deadline).await;
    }

    /// The child's `initialize` result.
    pub(crate) async fn initialize_result(&self, deadline: Instant) -> Result<Value, Failure> {
        let running = self.inner.ensure(deadline).await?;
        Ok(running.init_result.get().cloned().unwrap_or(Value::Null))
    }

    /// Forwards a request and returns the child's raw reply, which carries
    /// the hub's id; the caller restores the client's. `permit` is the
    /// caller's in-flight place; it is kept until the child answers or, if
    /// the request is abandoned, until its cancellation is sent.
    ///
    /// A request that never reached a child that has just died is sent once
    /// more to its replacement.
    pub(crate) async fn request(
        &self,
        mut msg: Value,
        deadline: Instant,
        permit: &mut Option<OwnedSemaphorePermit>,
    ) -> Result<Value, Failure> {
        for attempt in 0..2 {
            let running = self.inner.ensure(deadline).await?;
            match running.call(&mut msg, deadline, permit).await {
                Ok(reply) => return Ok(reply),
                Err(CallError::NotSent) if attempt == 0 => {}
                Err(CallError::TimedOut) => {
                    self.inner.note_timeout(&running);
                    return Err(Failure::Timeout);
                }
                Err(error) => return Err(failure(error)),
            }
        }
        Err(Failure::ChildGone)
    }

    /// The server's state for `/healthz`: no command, no environment, no
    /// text from the child.
    pub(crate) fn health_json(&self) -> Value {
        let running = self
            .inner
            .slot
            .try_lock()
            .is_ok_and(|slot| slot.running.as_ref().is_some_and(|r| r.is_alive()));
        json!({
            "name": self.inner.server.name,
            "kind": "resident",
            "running": running,
            "restarts": self.inner.health.restarts.load(Ordering::Relaxed),
            "last_error": self.inner.health.last().map(ErrorClass::as_str),
        })
    }

    /// Stops the child, and a child still starting, and waits for their
    /// supervisors, so no process outlives the call.
    pub(crate) async fn shutdown(&self) {
        self.inner.closed.send_replace(true);
        let starting = self.inner.slot.lock().await.starting.take();
        if let Some(starting) = starting {
            // The start sees `closed` and stops its own child.
            let _ = tokio::time::timeout(
                self.inner.limits.init_timeout() + Duration::from_secs(30),
                starting.task,
            )
            .await;
        }
        let running = self.inner.slot.lock().await.running.take();
        if let Some(running) = running {
            running.signals.stop.notify_one();
            reap(&running).await;
        }
    }
}

impl Inner {
    /// Counts a request that timed out. After several in a row the hub asks
    /// the child itself whether it is alive; only a child that does not
    /// answer is restarted, so slow tool calls never restart a shared child.
    fn note_timeout(self: &Arc<Self>, running: &Arc<Running>) {
        let silent = running.timeouts_in_a_row.fetch_add(1, Ordering::Relaxed) + 1;
        if silent < STUCK_AFTER || running.probing.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = Arc::clone(self);
        let running = Arc::clone(running);
        tokio::spawn(async move {
            let deadline = Instant::now() + PING_DEADLINE.min(this.limits.request_timeout());
            let mut ping = json!({"jsonrpc": "2.0", "method": "ping"});
            let mut no_permit = None;
            if running
                .call(&mut ping, deadline, &mut no_permit)
                .await
                .is_err()
                && running.is_alive()
            {
                tracing::warn!(server = %this.server.name, "child did not answer a ping; restarting it");
                this.health.record(ErrorClass::Stuck);
                running.signals.stop.notify_one();
            }
            running.probing.store(false, Ordering::Release);
        });
    }

    /// The running, initialised child, starting it if need be. Concurrent
    /// first requests share one start, which no caller can cancel.
    async fn ensure(self: &Arc<Self>, deadline: Instant) -> Result<Arc<Running>, Failure> {
        let mut done = {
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
                self.note_death(&mut slot, &dead);
                reap(&dead).await;
            }
            if let Some(starting) = &slot.starting {
                starting.done.clone()
            } else {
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
                let (publish, done) = watch::channel(None);
                let task = tokio::spawn(Arc::clone(self).run_start(publish));
                slot.starting = Some(Starting {
                    done: done.clone(),
                    task,
                });
                done
            }
        };
        let outcome = tokio::time::timeout_at(deadline, done.wait_for(Option::is_some))
            .await
            .map_err(|_| Failure::Timeout)?
            .map_err(|_| Failure::Unavailable)?
            .clone();
        match outcome {
            Some(Ok(running)) => Ok(running),
            _ => Err(Failure::Unavailable),
        }
    }

    /// Applies the back-off to a child that died: counted from the moment it
    /// died, at once if it had been up for less than `restart_stable_secs`,
    /// so a child a caller can crash with one request is not restarted at
    /// full speed. A long run resets it.
    fn note_death(&self, slot: &mut Slot, dead: &Running) {
        if *self.closed.borrow() {
            return;
        }
        let ended = dead
            .signals
            .ended_at
            .get()
            .copied()
            .unwrap_or_else(Instant::now);
        let stable = slot.up_since.take().is_some_and(|since| {
            ended.saturating_duration_since(since) >= self.limits.restart_stable()
        });
        if stable {
            slot.failures = 0;
            slot.retry_at = None;
        } else {
            slot.failures = slot.failures.saturating_add(1);
            slot.retry_at = Some(ended + backoff(slot.failures));
        }
    }

    /// Runs one start to its end and publishes the outcome through the slot.
    async fn run_start(self: Arc<Self>, publish: watch::Sender<Option<StartOutcome>>) {
        let result = self.start().await;
        let mut slot = self.slot.lock().await;
        slot.starting = None;
        let outcome = match result {
            Ok(running) if *self.closed.borrow() => {
                // The hub stopped while the child came up: nobody will use it.
                running.signals.stop.notify_one();
                reap(&running).await;
                Err(ErrorClass::InitFailed)
            }
            Ok(running) => {
                slot.running = Some(Arc::clone(&running));
                slot.up_since = Some(Instant::now());
                Ok(running)
            }
            Err(class) => {
                if !*self.closed.borrow() {
                    self.health.record(class);
                    slot.failures = slot.failures.saturating_add(1);
                    let delay = backoff(slot.failures);
                    slot.retry_at = Some(Instant::now() + delay);
                    tracing::warn!(
                        server = %self.server.name,
                        error_class = class.as_str(),
                        retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        "start failed"
                    );
                }
                Err(class)
            }
        };
        drop(slot);
        publish.send_replace(Some(outcome));
    }

    /// Spawns the child and runs the hub's own `initialize` handshake.
    async fn start(&self) -> Result<Arc<Running>, ErrorClass> {
        let spawned =
            proc::spawn(&self.server, self.state_dir.as_deref()).map_err(|e| match e {
                SpawnError::EnvFile(_) => ErrorClass::EnvFile,
                SpawnError::Os(_) => ErrorClass::SpawnFailed,
            })?;
        tracing::info!(server = %self.server.name, pid = spawned.pid, "child started");

        let signals = Arc::new(Signals {
            alive: AtomicBool::new(true),
            stop: Notify::new(),
            close_stdin: Notify::new(),
            ended_at: OnceLock::new(),
        });
        let (writer, queue) = mpsc::channel(WRITE_QUEUE);
        let running = Arc::new(Running {
            signals: Arc::clone(&signals),
            writer,
            pending: Pending::default(),
            init_result: OnceLock::new(),
            timeouts_in_a_row: AtomicU32::new(0),
            probing: AtomicBool::new(false),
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
            spawned.stderr_task,
            Arc::clone(&running),
            self.limits.stop_grace(),
            Arc::clone(&self.health),
            self.server.name.clone(),
        ));
        *running.supervisor.lock().expect("supervisor lock poisoned") = Some(supervisor);

        let mut init = json!({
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
        let mut no_permit = None;
        let handshake = tokio::select! {
            reply = running.call(&mut init, deadline, &mut no_permit) => Some(reply),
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
    stderr_task: JoinHandle<()>,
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
            // The documented order: end of input first, which is the only
            // request that reaches a process outside the group (`docker exec
            // -i`), then SIGTERM, then SIGKILL, each after the grace.
            running.signals.close_stdin.notify_one();
            proc::stop(&mut child, pid, grace).await;
        }
    }
    running.signals.mark_dead();
    running.pending.fail_all();
    // The group is gone, so the pipe ends; let the reader report its totals.
    let _ = tokio::time::timeout(grace, stderr_task).await;
}

/// Writes queued lines to the child's stdin, whole, in order. Being the only
/// writer, and never cancelled mid-line by a caller, it cannot leave half a
/// message in the pipe the way a timed-out request writing for itself could.
/// It closes the child's stdin when told to stop, or when the queue closes.
async fn write_loop(
    mut stdin: ChildStdin,
    mut queue: mpsc::Receiver<Vec<u8>>,
    signals: Arc<Signals>,
    on_failure: impl FnOnce(),
) {
    loop {
        let line = tokio::select! {
            line = queue.recv() => match line {
                Some(line) => line,
                None => return,
            },
            () = signals.close_stdin.notified() => return,
        };
        let written = async {
            stdin.write_all(&line).await?;
            stdin.flush().await
        };
        let written = tokio::select! {
            written = written => written,
            // A child that is not reading must not keep its stdin open.
            () = signals.close_stdin.notified() => return,
        };
        if written.is_err() {
            on_failure();
            signals.mark_dead();
            signals.stop.notify_one();
            return;
        }
    }
}

/// Routes each line the child writes: answers to their waiters, requests the
/// child makes of its client refused (a `ping` answered), notifications
/// dropped.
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
    running.signals.mark_dead();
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
        let reply = if msg.get("method").and_then(Value::as_str) == Some("ping") {
            // The one request the specification requires every party to
            // answer; some servers treat a refused ping as a dead client.
            json!({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        } else {
            // A shared child has no single client to ask.
            rpc::error_response(
                &msg["id"],
                -32601,
                "this hub does not route server-initiated requests",
            )
        };
        // A full queue means the child is not reading; dropping the answer
        // is the right response to it.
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

    fn fake_server() -> Server {
        use crate::config::StderrMode;
        Server {
            name: "fake".to_owned(),
            kind: crate::config::ServerKind::Resident,
            command: PathBuf::from("/bin/sh"),
            args: vec![
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_mcp.sh").to_owned(),
            ],
            env: std::collections::BTreeMap::new(),
            env_file: None,
            working_dir: None,
            user: None,
            group: None,
            stderr: StderrMode::Count,
            idle_timeout: None,
            scope: crate::config::Scope::Node,
            scope_declared: false,
        }
    }

    fn call_message(tool: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": "client", "method": "tools/call",
               "params": {"name": tool, "arguments": {}}})
    }

    async fn text_of(resident: &Resident, tool: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = resident
            .request(call_message(tool), deadline, &mut None)
            .await
            .expect("answered");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn pending_len(resident: &Resident) -> usize {
        let deadline = Instant::now() + Duration::from_secs(10);
        resident
            .inner
            .ensure(deadline)
            .await
            .expect("running")
            .pending
            .len()
    }

    #[tokio::test]
    async fn a_timed_out_request_leaves_no_pending_entry() {
        let resident = Resident::new(fake_server(), Limits::default(), None);
        let deadline = Instant::now() + Duration::from_millis(300);
        let outcome = resident
            .request(call_message("hang"), deadline, &mut None)
            .await;
        assert_eq!(outcome, Err(Failure::Timeout));
        assert_eq!(pending_len(&resident).await, 0, "the entry is gone");
        resident.shutdown().await;
    }

    #[tokio::test]
    async fn a_dropped_request_leaves_no_pending_entry_and_is_cancelled() {
        let resident = Resident::new(fake_server(), Limits::default(), None);
        let permit = resident.try_admit().expect("a place");
        let mut held = Some(permit);
        let deadline = Instant::now() + Duration::from_secs(30);
        // The caller walks away mid-request: the future is dropped.
        let walked = tokio::time::timeout(
            Duration::from_millis(400),
            resident.request(call_message("hang"), deadline, &mut held),
        )
        .await;
        assert!(walked.is_err(), "the request was still waiting");
        assert!(held.is_none(), "the permit went to the cancellation");
        assert_eq!(pending_len(&resident).await, 0, "the entry is gone");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            text_of(&resident, "cancels").await,
            "1",
            "told to the child"
        );
        resident.shutdown().await;
    }

    #[test]
    fn failures_have_fixed_text() {
        for failure in [Failure::Unavailable, Failure::Timeout, Failure::ChildGone] {
            assert_ne!(failure.message(), "", "{failure:?}");
        }
    }
}
