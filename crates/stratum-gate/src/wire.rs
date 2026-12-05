//! The gate's request grammar, upstream exchange and token buckets, for a
//! process that must treat its callers exactly as the gate treats its own:
//! the pod proxy, which faces job containers on per-lease Unix sockets.
//!
//! Nothing here is a second copy. These are the gate's own items, used by
//! the gate on every request, re-exported so that another crate runs the
//! same code: what the gate refuses, a user of this module refuses for the
//! same reason.
//!
//! # What is here
//!
//! - **Reading a request.** [`Conn`] wraps any stream (TCP or Unix).
//!   [`Conn::read_head`] reads one head under [`MAX_HEAD_BYTES`] and a
//!   deadline; [`parse_request_head`] applies the strict HTTP/1.1 grammar
//!   (one origin-form request line, CRLF only, no folding, single `Host`,
//!   `Authorization`, `Content-Length`, `Content-Type` and `Origin`, no
//!   `Transfer-Encoding`, `Upgrade` or `Expect`, `PUT` with a length, no body
//!   on `GET`, `HEAD` or `DELETE`). A breach is a [`GrammarError`], which the
//!   gate answers with 400.
//! - **Reading a body.** [`Conn::read_body_within`] reads exactly the
//!   declared length into one allocation, with a stall bound per read and a
//!   deadline for the whole body. The gate uses [`REQUEST_BODY_TIMEOUT`] and
//!   [`REQUEST_BODY_DEADLINE`] and answers either running out with 408; the
//!   proxy's whole-body deadline is its own (60 s in the contract).
//! - **Writing a response.** [`Conn::write_all_within`] is the only write:
//!   each write must make progress within a stall bound, so a peer that
//!   stops reading is cut off. [`reason`] gives the gate's reason phrase.
//!   [`Conn::shutdown`] closes with a bounded linger, so a refusal sent
//!   before an unread body is not destroyed by a reset.
//! - **Sending upstream.** [`Outgoing`] is a request built from parsed
//!   parts; [`exchange`] sends it once over a new connection to a
//!   [`Target`] (`host:port` over TCP, or a Unix socket path) and reads the
//!   final response head within one deadline. [`relay`] writes the answer
//!   to the caller with framing it generates itself, never passing the
//!   fields [`is_dropped_response_field`] names; remove any further fields
//!   from [`Answer::head`] first. [`read_limited`] reads a body into memory
//!   up to a limit instead.
//! - **Rate limits.** [`TokenBucket`] is the bucket behind the gate's
//!   signed pod-request limits, driven by a monotonic reading the caller
//!   passes in; the gate's figures are the `DEFAULT_*` constants here.
//! - **Time.** [`Clock`], with [`SystemClock`] in production and
//!   [`ManualClock`] for tests. A `ManualClock` moves in whole seconds;
//!   to test a bucket below one second, pass [`Duration`](std::time::Duration)
//!   readings to the bucket directly.
//! - **Paths.** [`PodPath`] is the parse the gate applies to
//!   `/pods/<owner>/…` (with [`PodPath::is_acl`] for the ACL test).
//! - **Long polls.** [`POLL_DEADLINE`] bounds a whole poll that asks the
//!   controller to wait 30 s: the gate's directory poll and the proxy's
//!   lease-view poll.
//!
//! # Example: one request on a stream
//!
//! ```
//! use std::time::Duration;
//! use stratum_gate::wire::{parse_request_head, reason, Conn, GrammarError, MAX_HEAD_BYTES};
//! use tokio::io::AsyncWriteExt as _;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (client, server) = tokio::io::duplex(4096);
//! let mut client = client;
//! client
//!     .write_all(b"PUT /pods/x/a.txt HTTP/1.1\r\nHost: node\r\nContent-Length: 2\r\n\r\nhi")
//!     .await?;
//!
//! let mut conn = Conn::new(server);
//! let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
//! let raw = conn.read_head(MAX_HEAD_BYTES, deadline).await.map_err(|e| format!("{e:?}"))?;
//! let head = parse_request_head(&raw)?;
//! assert_eq!((head.method.as_str(), head.path()), ("PUT", "/pods/x/a.txt"));
//!
//! let length = usize::try_from(head.content_length.unwrap_or(0))?;
//! let body = conn
//!     .read_body_within(length, Duration::from_secs(10), Duration::from_secs(60))
//!     .await?;
//! assert_eq!(body, b"hi");
//!
//! let answer = format!("HTTP/1.1 204 {}\r\nConnection: close\r\n\r\n", reason(204));
//! conn.write_all_within(answer.as_bytes(), Duration::from_secs(10)).await?;
//! conn.shutdown(Duration::from_millis(500)).await;
//!
//! // The grammar refuses what the gate refuses.
//! assert_eq!(
//!     parse_request_head(b"GET http://node/ HTTP/1.1\r\nHost: node").unwrap_err(),
//!     GrammarError::TargetForm
//! );
//! # Ok(())
//! # }
//! ```
//!
//! # Example: forwarding with only some fields
//!
//! ```no_run
//! use std::time::Duration;
//! use stratum_gate::wire::{exchange, relay, Conn, ConnectionEnd, Outgoing, Target};
//!
//! # async fn forward(caller: &mut Conn<tokio::net::UnixStream>) -> Result<(), Box<dyn std::error::Error>> {
//! let request = Outgoing {
//!     method: "GET".to_owned(),
//!     target: "/pods/x/a.txt".to_owned(),
//!     headers: vec![("Authorization", "Nostr ...".to_owned())],
//!     host: "node.example".to_owned(),
//!     body: Vec::new(),
//! };
//! let target = Target::Tcp("gate-proxy-listener:7462".to_owned());
//! let mut answer = exchange(&target, &request, Duration::from_secs(60))
//!     .await
//!     .map_err(|e| format!("{e:?}"))?;
//! // Keep only the fields this relay passes; framing is generated anyway.
//! answer.head.headers.retain(|(name, _)| {
//!     ["content-type", "content-length", "etag", "retry-after"]
//!         .iter()
//!         .any(|keep| name.eq_ignore_ascii_case(keep))
//! });
//! let _ = relay(answer, caller, ConnectionEnd::Close, Duration::from_secs(60), Duration::from_secs(10))
//!     .await;
//! # Ok(())
//! # }
//! ```

pub use crate::clock::{Clock, ManualClock, SystemClock};
pub use crate::http::{
    is_dropped_response_field, parse_request_head, parse_response_head, reason, response_framing,
    Conn, ConnectionEnd, Framing, GrammarError, HeadError, RequestHead, ResponseHead,
    MAX_HEAD_BYTES,
};
pub use crate::poller::POLL_DEADLINE;
pub use crate::ratelimit::{
    TokenBucket, DEFAULT_APP_KEYS_BURST, DEFAULT_APP_KEYS_RATE, DEFAULT_NODE_BURST,
    DEFAULT_NODE_RATE, DEFAULT_PRINCIPAL_BURST, DEFAULT_PRINCIPAL_RATE,
};
pub use crate::upstream::{
    exchange, read_limited, relay, Answer, Outgoing, RelayError, Target, UpstreamError,
};
pub use crate::{
    REQUEST_BODY_DEADLINE, REQUEST_BODY_TIMEOUT, REQUEST_HEAD_TIMEOUT, UPSTREAM_TIMEOUT,
};
pub use stratum_node_core::PodPath;
