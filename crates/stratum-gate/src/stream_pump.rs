//! The byte pump between a client and the controller once a session stream is
//! upgraded.
//!
//! The pump has two directions, each in its own future, so one that is
//! blocked (a client that has stopped reading) never stops the other, and no
//! read is ever abandoned half-way. There is no idle deadline anywhere: a
//! terminal that is quiet for hours stays open. What is bounded is
//! progress:
//!
//! - every write to the client must make progress within `stall`, so a client
//!   that has stopped reading is dropped after that long, whether or not the
//!   controller has noticed yet;
//! - once the controller's side has ended, the client has `stall` more to
//!   finish its own side (read what it was sent and close); a client that
//!   sits there without closing is dropped.
//!
//! The controller applies the same 10 seconds to its own writes to a client
//! that does not read, but the gate's bound is a change in behaviour, not
//! only a backstop: it counts from the moment the client's TCP window is full
//! and the gate cannot write, which is earlier than the moment the
//! controller's own write blocks (the socket buffer between the two fills
//! first). For a session writing steadily the difference is a few seconds.
//! For a session writing a trickle (`top`, `tail -f`) and a client whose
//! network is down for 10 seconds or more, the gate now cuts the client where
//! the controller's buffering would have held the stream for much longer
//! (about 200 KiB of output before the controller's own write blocked). The
//! member reattaches and tmux keeps the session. A client that makes
//! progress, however slowly, is not cut.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// Longest a write to a client may make no progress, and, once the controller
/// has closed the stream, the longest the client has to close its own side.
/// It equals the controller's write bound (10 seconds), so the two ends of one
/// stream give up on a client that does not read at the same pace.
pub(crate) const SESSION_STREAM_STALL: Duration = Duration::from_secs(10);

/// Bytes moved per read.
const CHUNK: usize = 8 * 1024;

/// A byte count as `u64`.
fn len64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// How a pumped stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Both sides finished: the controller ended the stream and the client
    /// closed after it, or the client closed and the controller then ended.
    Closed,
    /// A write to the client made no progress for the stall bound: it had
    /// stopped reading.
    ClientStalled,
    /// The controller ended the stream and the client did not close within the
    /// stall bound.
    ClientNeverClosed,
    /// The client's connection failed (a reset).
    ClientGone,
}

impl Outcome {
    /// Whether the client's socket should be reset instead of closed
    /// politely: it holds output it will not read, so a graceful close would
    /// leave the connection open behind it.
    pub(crate) fn abort(self) -> bool {
        matches!(self, Self::ClientStalled | Self::ClientNeverClosed)
    }

    /// The decision recorded in the request log.
    pub(crate) fn decision(self) -> &'static str {
        match self {
            Self::Closed => "session_stream_closed",
            Self::ClientStalled => "session_stream_client_stalled",
            Self::ClientNeverClosed => "session_stream_client_never_closed",
            Self::ClientGone => "session_stream_client_gone",
        }
    }
}

/// The end of a pumped stream and the bytes it carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamEnd {
    pub(crate) outcome: Outcome,
    /// Bytes written to the controller.
    pub(crate) to_upstream: u64,
    /// Bytes written to the client.
    pub(crate) to_client: u64,
}

/// Why the downward pump stopped early.
enum Cut {
    Stalled,
    Gone,
}

/// Writes `data` to the client, each write making progress within `stall`.
async fn write_to_client<W: AsyncWrite + Unpin>(
    client: &mut W,
    mut data: &[u8],
    stall: Duration,
    sent: &AtomicU64,
) -> Result<(), Cut> {
    while !data.is_empty() {
        match tokio::time::timeout(stall, client.write(data)).await {
            Ok(Ok(0)) | Err(_) => return Err(Cut::Stalled),
            Ok(Ok(n)) => {
                sent.fetch_add(len64(n), Ordering::Relaxed);
                data = &data[n..];
            }
            Ok(Err(_)) => return Err(Cut::Gone),
        }
    }
    Ok(())
}

/// Controller to client: `first`, then everything the controller sends, then
/// the end of the client's stream.
async fn down<R, W>(
    upstream: &mut R,
    client: &mut W,
    first: &[u8],
    stall: Duration,
    sent: &AtomicU64,
) -> Result<(), Cut>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    write_to_client(client, first, stall, sent).await?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        // An error is the controller going away abruptly: the same as its end.
        let n = upstream.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        write_to_client(client, &buf[..n], stall, sent).await?;
    }
    let _ = tokio::time::timeout(stall, client.shutdown()).await;
    Ok(())
}

/// How the upward pump stopped.
enum UpEnd {
    /// The client closed its side cleanly.
    ClientClosed,
    /// The client's connection failed.
    ClientGone,
}

/// Client to controller: `first`, then everything the client sends. When the
/// controller has gone, what the client sends is read and discarded until it
/// closes, so that a client still reading the tail of the output is not reset
/// by its own keystrokes arriving at a closed socket.
async fn up<R, W>(client: &mut R, upstream: &mut W, first: &[u8], sent: &AtomicU64) -> UpEnd
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut upstream_open = true;
    if !first.is_empty() {
        if upstream.write_all(first).await.is_ok() {
            sent.fetch_add(len64(first.len()), Ordering::Relaxed);
        } else {
            upstream_open = false;
        }
    }
    let mut buf = vec![0u8; CHUNK];
    loop {
        match client.read(&mut buf).await {
            Ok(0) => {
                let _ = upstream.shutdown().await;
                return UpEnd::ClientClosed;
            }
            Err(_) => return UpEnd::ClientGone,
            Ok(n) => {
                if upstream_open {
                    if upstream.write_all(&buf[..n]).await.is_ok() {
                        sent.fetch_add(len64(n), Ordering::Relaxed);
                    } else {
                        upstream_open = false;
                    }
                }
            }
        }
    }
}

/// Pumps bytes between the client and the controller until the stream is
/// over, as described in the module documentation. `to_client_first` and
/// `to_upstream_first` are bytes already read from each side that are
/// written before anything more is read.
pub(crate) async fn pump_session_stream<CR, CW, UR, UW>(
    client_read: &mut CR,
    client_write: &mut CW,
    upstream_read: &mut UR,
    upstream_write: &mut UW,
    to_client_first: &[u8],
    to_upstream_first: &[u8],
    stall: Duration,
) -> StreamEnd
where
    CR: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
    UR: AsyncRead + Unpin,
    UW: AsyncWrite + Unpin,
{
    let to_client = AtomicU64::new(0);
    let to_upstream = AtomicU64::new(0);
    let outcome = {
        let down = down(
            upstream_read,
            client_write,
            to_client_first,
            stall,
            &to_client,
        );
        let up = up(client_read, upstream_write, to_upstream_first, &to_upstream);
        tokio::pin!(down, up);
        tokio::select! {
            ended = &mut down => match ended {
                Err(Cut::Stalled) => Outcome::ClientStalled,
                Err(Cut::Gone) => Outcome::ClientGone,
                // The controller has ended the stream and the client has been
                // told: it has `stall` to finish its own side.
                Ok(()) => match tokio::time::timeout(stall, &mut up).await {
                    Ok(UpEnd::ClientClosed) => Outcome::Closed,
                    Ok(UpEnd::ClientGone) => Outcome::ClientGone,
                    Err(_) => Outcome::ClientNeverClosed,
                },
            },
            ended = &mut up => match ended {
                UpEnd::ClientGone => Outcome::ClientGone,
                // The client closed first; the controller ends the stream in
                // answer, and any write to the client is bounded as always.
                UpEnd::ClientClosed => match down.await {
                    Ok(()) => Outcome::Closed,
                    Err(Cut::Stalled) => Outcome::ClientStalled,
                    Err(Cut::Gone) => Outcome::ClientGone,
                },
            },
        }
    };
    StreamEnd {
        outcome,
        to_upstream: to_upstream.load(Ordering::Relaxed),
        to_client: to_client.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, split, DuplexStream};

    const STALL: Duration = Duration::from_secs(10);

    /// The test's ends of a pump running over two in-memory streams.
    struct Rig {
        /// The client's end.
        client: DuplexStream,
        /// The controller's end.
        controller: DuplexStream,
        task: tokio::task::JoinHandle<StreamEnd>,
    }

    fn rig(client_room: usize, to_client: &'static [u8], to_upstream: &'static [u8]) -> Rig {
        let (client, gate_client) = duplex(client_room);
        let (controller, gate_controller) = duplex(1 << 20);
        let task = tokio::spawn(async move {
            let (mut cr, mut cw) = split(gate_client);
            let (mut ur, mut uw) = split(gate_controller);
            pump_session_stream(
                &mut cr,
                &mut cw,
                &mut ur,
                &mut uw,
                to_client,
                to_upstream,
                STALL,
            )
            .await
        });
        Rig {
            client,
            controller,
            task,
        }
    }

    async fn ended(task: tokio::task::JoinHandle<StreamEnd>) -> StreamEnd {
        tokio::time::timeout(Duration::from_secs(300), task)
            .await
            .expect("the pump ended")
            .expect("the pump did not panic")
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_flow_both_ways_and_a_quiet_hour_is_not_an_idle_timeout() {
        let mut rig = rig(1 << 16, b"", b"");
        rig.controller.write_all(b"prompt$ ").await.unwrap();
        let mut got = [0u8; 8];
        rig.client.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"prompt$ ");
        // Nothing either way for hours.
        tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
        assert!(!rig.task.is_finished(), "a quiet terminal stays open");
        rig.client.write_all(b"ls\n").await.unwrap();
        let mut typed = [0u8; 3];
        rig.controller.read_exact(&mut typed).await.unwrap();
        assert_eq!(&typed, b"ls\n");
        // The client closes; the controller ends in answer.
        rig.client.shutdown().await.unwrap();
        let mut rest = Vec::new();
        rig.controller.read_to_end(&mut rest).await.unwrap();
        rig.controller.shutdown().await.unwrap();
        let end = ended(rig.task).await;
        assert_eq!(end.outcome, Outcome::Closed);
        assert_eq!((end.to_client, end.to_upstream), (8, 3));
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_is_dropped_at_the_stall_bound() {
        // The client end holds 64 bytes and nobody reads it.
        let mut rig = rig(64, b"", b"");
        rig.controller.write_all(&[b'x'; 4096]).await.unwrap();
        let start = tokio::time::Instant::now();
        let end = ended(rig.task).await;
        assert_eq!(end.outcome, Outcome::ClientStalled);
        assert!(end.outcome.abort());
        assert_eq!(start.elapsed(), STALL, "dropped exactly at the bound");
        drop(rig.client);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_reader_that_makes_progress_is_not_cut() {
        let mut rig = rig(64, b"", b"");
        let data = [b'y'; 2048];
        let mut sent = 0;
        let mut seen = Vec::new();
        while seen.len() < data.len() {
            if sent < data.len() {
                rig.controller
                    .write_all(&data[sent..sent + 512])
                    .await
                    .unwrap();
                sent += 512;
            }
            // Eight seconds between reads is slower than the controller's
            // pace but inside the bound for every write.
            tokio::time::sleep(Duration::from_secs(8)).await;
            let mut buf = [0u8; 512];
            while seen.len() < sent {
                let n = rig.client.read(&mut buf).await.unwrap();
                seen.extend_from_slice(&buf[..n]);
            }
        }
        assert!(!rig.task.is_finished());
        assert_eq!(seen, data);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_reads_the_tail_and_closes_after_the_controller_ends_is_closed() {
        let mut rig = rig(1 << 16, b"", b"");
        rig.controller.write_all(b"goodbye").await.unwrap();
        rig.controller.shutdown().await.unwrap();
        let mut tail = Vec::new();
        rig.client.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"goodbye");
        // Its own keystrokes arriving after the controller has gone are
        // discarded, not an error, and it then closes.
        rig.client.write_all(b"q").await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!rig.task.is_finished());
        rig.client.shutdown().await.unwrap();
        let end = ended(rig.task).await;
        assert_eq!(end.outcome, Outcome::Closed);
        assert_eq!(end.to_client, 7);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_never_closes_after_the_controller_ends_is_dropped() {
        let mut rig = rig(1 << 16, b"", b"");
        rig.controller.write_all(b"bye").await.unwrap();
        rig.controller.shutdown().await.unwrap();
        let mut tail = [0u8; 3];
        rig.client.read_exact(&mut tail).await.unwrap();
        let start = tokio::time::Instant::now();
        let end = ended(rig.task).await;
        assert_eq!(end.outcome, Outcome::ClientNeverClosed);
        assert!(end.outcome.abort());
        assert_eq!(start.elapsed(), STALL);
        drop(rig.client);
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_read_with_the_head_are_written_first_and_counted() {
        let mut rig = rig(1 << 16, b"left-over output", b"left-over input");
        let mut out = [0u8; 16];
        rig.client.read_exact(&mut out).await.unwrap();
        assert_eq!(&out, b"left-over output");
        let mut inp = [0u8; 15];
        rig.controller.read_exact(&mut inp).await.unwrap();
        assert_eq!(&inp, b"left-over input");
        rig.client.write_all(b"+").await.unwrap();
        rig.client.shutdown().await.unwrap();
        rig.controller.shutdown().await.unwrap();
        let end = ended(rig.task).await;
        assert_eq!(end.outcome, Outcome::Closed);
        assert_eq!((end.to_client, end.to_upstream), (16, 16));
    }

    /// Over real sockets, where a duplex cannot show a reset: a client that
    /// never reads is dropped at the bound, its connection is reset, and it
    /// does not get the megabytes the gate and the kernel held for it.
    #[tokio::test]
    async fn a_stalled_real_client_is_reset_and_not_left_established() {
        use tokio::net::{TcpListener, TcpStream, UnixStream};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).await.unwrap();
        let (mut gate_side, _) = listener.accept().await.unwrap();
        let (mut controller, mut gate_controller) = UnixStream::pair().unwrap();

        let stall = Duration::from_millis(300);
        let pump = tokio::spawn(async move {
            let end = {
                let (mut cr, mut cw) = gate_side.split();
                let (mut ur, mut uw) = gate_controller.split();
                pump_session_stream(&mut cr, &mut cw, &mut ur, &mut uw, b"", b"", stall).await
            };
            if end.outcome.abort() {
                gate_side.set_zero_linger().unwrap();
            }
            drop(gate_side);
            end
        });

        // The controller writes until the pump lets go; the client never reads.
        let writer = tokio::spawn(async move {
            let chunk = vec![b'o'; 64 * 1024];
            let mut total = 0u64;
            while controller.write_all(&chunk).await.is_ok() {
                total += len64(chunk.len());
                if total > 1 << 30 {
                    break;
                }
            }
            total
        });
        let end = tokio::time::timeout(Duration::from_secs(30), pump)
            .await
            .expect("the pump ended")
            .unwrap();
        assert_eq!(end.outcome, Outcome::ClientStalled);

        // The client now sees the connection reset (or ended) quickly, not the
        // held output and an open connection.
        let mut seen = 0u64;
        let mut buf = vec![0u8; 64 * 1024];
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match client.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => seen += len64(n),
                }
            }
        })
        .await;
        assert!(result.is_ok(), "the client's connection ended");
        assert!(
            seen < end.to_client.max(1) * 2 + (1 << 20),
            "the client was not handed everything that was held"
        );
        writer.abort();
    }
}
