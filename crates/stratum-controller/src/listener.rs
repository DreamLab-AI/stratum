//! The listener the server accepts on: a bound on simultaneous connections
//! and a deadline on reading each request head (A1, round 3 review).
//!
//! `axum::serve` gives hyper no timer, so hyper's own header-read timeout is
//! inert, and it accepts without limit. Both bounds are therefore applied
//! here, below hyper, with nothing but tokio:
//!
//! - [`Limited::accept`] waits for one of [`MAX_CONNECTIONS`] permits before
//!   accepting; the permit lives in the accepted stream and is returned when
//!   hyper drops the connection. Further clients wait in the kernel's listen
//!   backlog.
//! - Each [`GuardedStream`] carries a [`HeadGate`]. While the gate is armed,
//!   a read that is still pending at the deadline fails with
//!   [`io::ErrorKind::TimedOut`] and hyper closes the connection. The gate
//!   is armed at accept and again after every response, so the deadline
//!   covers the first request head, each later head on a kept-alive
//!   connection and an idle kept-alive connection alike. The request policy
//!   disarms it when a request reaches it (the head is complete), and reads
//!   the body under its own deadline.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// Most connections served at once: 64. Each holds at most one request in
/// flight (HTTP/1.1 without pipelining in parallel), so this also bounds the
/// requests whose head or body is being read before authentication. The
/// API is a loopback administration interface with one operator; 64 leaves
/// ample room for a browser's parallel connections and the CLI.
pub const MAX_CONNECTIONS: usize = 64;

/// Longest time to receive a complete request head, measured from accept or
/// from the end of the previous response: 10 seconds. A kept-alive
/// connection that sends nothing for this long is closed.
pub const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(10);

/// Longest time to receive a complete request body once its head has been
/// read: 10 seconds. A body is at most `limits.max_body_bytes` (1 MiB at
/// most) over loopback, which takes milliseconds.
pub const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// The head deadline of one connection, shared between the stream and the
/// request policy.
#[derive(Debug)]
pub(crate) struct HeadGate {
    timeout: Duration,
    deadline: Mutex<Option<Instant>>,
}

impl HeadGate {
    fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            deadline: Mutex::new(Some(Instant::now() + timeout)),
        }
    }

    fn deadline(&self) -> Option<Instant> {
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the head deadline: the next request head must arrive within
    /// the timeout from now.
    pub(crate) fn arm(&self) {
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Instant::now() + self.timeout);
    }

    /// Stops the head deadline: a head has arrived and its request is being
    /// handled.
    pub(crate) fn disarm(&self) {
        *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The per-connection value the router sees as `ConnectInfo`, giving the
/// request policy the connection's [`HeadGate`].
#[derive(Debug, Clone)]
pub(crate) struct Connection(pub(crate) Arc<HeadGate>);

impl Connected<IncomingStream<'_, Limited>> for Connection {
    fn connect_info(stream: IncomingStream<'_, Limited>) -> Self {
        Self(Arc::clone(&stream.io().gate))
    }
}

/// A TCP listener that accepts at most [`MAX_CONNECTIONS`] connections at
/// once and wraps each in a [`GuardedStream`].
#[derive(Debug)]
pub(crate) struct Limited {
    inner: TcpListener,
    permits: Arc<Semaphore>,
    head_timeout: Duration,
}

impl Limited {
    pub(crate) fn new(inner: TcpListener, max_connections: usize, head_timeout: Duration) -> Self {
        Self {
            inner,
            permits: Arc::new(Semaphore::new(max_connections)),
            head_timeout,
        }
    }
}

impl Listener for Limited {
    type Io = GuardedStream;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // The semaphore is never closed, so acquiring cannot fail; should it
        // ever, serving without a permit is refused by retrying.
        let permit = loop {
            if let Ok(permit) = Arc::clone(&self.permits).acquire_owned().await {
                break permit;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => {
                    let gate = Arc::new(HeadGate::new(self.head_timeout));
                    let sleep = Box::pin(tokio::time::sleep(self.head_timeout));
                    return (
                        GuardedStream {
                            inner: stream,
                            gate,
                            sleep,
                            _permit: permit,
                        },
                        addr,
                    );
                }
                Err(err) => accept_error(&err).await,
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// What axum's own listener does: a per-connection error is skipped, and
/// anything else (such as running out of file descriptors) is logged and
/// retried after a pause.
async fn accept_error(err: &io::Error) {
    if matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    ) {
        return;
    }
    tracing::error!(error = %err, "accept failed");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// An accepted connection holding its permit and its head deadline.
#[derive(Debug)]
pub(crate) struct GuardedStream {
    inner: TcpStream,
    gate: Arc<HeadGate>,
    sleep: Pin<Box<Sleep>>,
    _permit: OwnedSemaphorePermit,
}

fn head_timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "request head not received in time")
}

impl AsyncRead for GuardedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let deadline = self.gate.deadline();
        if deadline.is_some_and(|at| Instant::now() >= at) {
            return Poll::Ready(Err(head_timed_out()));
        }
        let this = &mut *self;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(result) => Poll::Ready(result),
            Poll::Pending => {
                let Some(at) = deadline else {
                    return Poll::Pending;
                };
                if this.sleep.deadline() != at {
                    this.sleep.as_mut().reset(at);
                }
                match this.sleep.as_mut().poll(cx) {
                    Poll::Ready(()) => Poll::Ready(Err(head_timed_out())),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
}

impl AsyncWrite for GuardedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}
