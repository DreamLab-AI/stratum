//! A tunnel through the lease's egress socket (Step 4f, slices 3 and 4).
//!
//! A job with approved egress has a second socket, read-only in its
//! container at `/run/stratum-egress/egress.sock`. It speaks HTTP `CONNECT`
//! and nothing else: [`connect`] sends one and returns the connection once
//! the service has answered 200. What the job then speaks over it is its
//! own (TLS to the destination, with the job's own trust roots: the service
//! never terminates it).
//!
//! The socket takes **no lease secret**: the service is the one process
//! with a route to the outside, so it is given none. A destination the
//! lease may not reach is refused by the service, not by this code; the
//! checks here are only that the host and port cannot break the request.

use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Why a tunnel could not be made.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EgressError {
    /// The socket could not be reached, or the exchange failed.
    #[error("the egress socket failed: {0}")]
    Io(#[from] io::Error),
    /// The host is not a plain name, or the port is 0.
    #[error("the destination is not host:port")]
    BadDestination,
    /// The service refused the tunnel.
    #[error("the egress service refused the tunnel: {status} {reason}")]
    Refused {
        /// The HTTP status: 403 for a destination the lease may not reach
        /// or an address that is not public, 429 for a limit, 502 when the
        /// destination could not be reached.
        status: u16,
        /// The service's reason, such as `not_listed` or `byte_cap`.
        reason: String,
    },
    /// The answer was not an HTTP response.
    #[error("the egress service's answer is malformed")]
    Malformed,
}

/// Whether `host` can go into a `CONNECT` line as it is: letters, digits,
/// hyphen and dot, up to 253 bytes. Anything else could end the line.
fn is_plain_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

/// The `host:port` of a `CONNECT` line: a plain name or IPv4 literal as it
/// is, an IPv6 literal in brackets, nothing else. `None` for a host that
/// could break the request or a port of 0.
fn authority(host: &str, port: u16) -> Option<String> {
    if port == 0 {
        return None;
    }
    if is_plain_host(host) {
        Some(format!("{host}:{port}"))
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        Some(format!("[{host}]:{port}"))
    } else {
        None
    }
}

/// Opens a tunnel to `host:port` through the egress socket at `socket`.
///
/// `host` is a DNS name, or, for a LAN destination the manifest lists as one,
/// an IP literal (IPv6 without brackets). Whether the lease may reach it is
/// the service's to say.
///
/// # Errors
///
/// [`EgressError::BadDestination`] for a host that is not a plain name or
/// an IP literal, or port 0; [`EgressError::Refused`] with the service's status and reason;
/// [`EgressError::Io`] and [`EgressError::Malformed`] for the connection.
pub fn connect(
    socket: &Path,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<UnixStream, EgressError> {
    let authority = authority(host, port).ok_or(EgressError::BadDestination)?;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n"
    )?;
    stream.flush()?;
    // The answer's head ends at the first blank line; read no further, so
    // not a byte of the tunnel is taken.
    let mut head = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 || stream.read(&mut byte)? == 0 {
            return Err(EgressError::Malformed);
        }
        head.push(byte[0]);
    }
    let text = std::str::from_utf8(&head).map_err(|_| EgressError::Malformed)?;
    let status: u16 = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or(EgressError::Malformed)?;
    if status == 200 {
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        return Ok(stream);
    }
    // A refusal's body is its reason, one short line.
    let mut reason = String::new();
    let _ = (&mut stream).take(256).read_to_string(&mut reason);
    Err(EgressError::Refused {
        status,
        reason: reason.trim().to_owned(),
    })
}
