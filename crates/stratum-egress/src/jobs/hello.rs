//! The server-name check of an external tunnel (Step 4f, slice 4): the
//! first bytes the job sends through a tunnel must be a TLS `ClientHello` whose
//! server name is the destination's host.
//!
//! The parsing is `rustls::server::Acceptor`, which reads a `ClientHello` far
//! enough to read its extensions and does nothing else; this service has no
//! TLS provider and no certificate. The bytes read are kept and forwarded
//! unchanged once the name has been checked, so the job's own handshake with
//! the destination is the one that runs.
//!
//! **What this does and does not buy.** It stops a job asking for one name
//! and being served another by name alone: the destination's own virtual
//! host, certificate and routing are chosen by the server name. It does not
//! see inside the encrypted connection, so a request whose `Host` header (or
//! `:authority`) differs from the server name, on a front end that routes by
//! it, is not caught; and a `ClientHello` that carries Encrypted Client Hello
//! shows only its outer name and is refused unless that is the destination.
//! The statement the member consents to says so.

use std::time::Duration;

use rustls::server::Acceptor;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::time::timeout;

/// The most bytes read looking for a `ClientHello`: far more than any
/// `ClientHello`, post-quantum key shares included, and bounded so that a job
/// cannot hold the service's memory.
pub(crate) const MAX_HELLO_BYTES: usize = 32 * 1024;

/// What the first bytes of a tunnel were.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Hello {
    /// A `ClientHello` naming this server (as sent, any case).
    Name(String),
    /// A `ClientHello` with no `server_name`.
    NoName,
    /// Not a TLS `ClientHello`: other bytes, a malformed hello, or a
    /// connection that ended or went quiet before a whole one arrived.
    Other,
}

/// Reads a `ClientHello` from `client`, starting with the `initial` bytes it
/// has already sent, within `within`. Returns every byte read, in order,
/// and what they were.
pub(crate) async fn read_hello<S: AsyncRead + Unpin>(
    client: &mut S,
    initial: Vec<u8>,
    within: Duration,
) -> (Vec<u8>, Hello) {
    let mut seen = initial;
    let outcome = timeout(within, async {
        let mut acceptor = Acceptor::default();
        let mut fed = 0;
        loop {
            while fed < seen.len() {
                let mut rest = &seen[fed..];
                match acceptor.read_tls(&mut rest) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => fed += n,
                }
            }
            match acceptor.accept() {
                Ok(Some(accepted)) => {
                    return accepted
                        .client_hello()
                        .server_name()
                        .map_or(Hello::NoName, |name| Hello::Name(name.to_owned()));
                }
                Ok(None) => {}
                Err(_) => return Hello::Other,
            }
            if seen.len() >= MAX_HELLO_BYTES {
                return Hello::Other;
            }
            let mut chunk = [0_u8; 4096];
            match client.read(&mut chunk).await {
                Ok(0) | Err(_) => return Hello::Other,
                Ok(n) => seen.extend_from_slice(&chunk[..n]),
            }
        }
    })
    .await;
    (seen, outcome.unwrap_or(Hello::Other))
}

/// Whether the name a hello carried is the destination's host: equal
/// ignoring ASCII case, and with no trailing dot on either side.
pub(crate) fn names_match(sent: &str, host: &str) -> bool {
    sent.trim_end_matches('.')
        .eq_ignore_ascii_case(host.trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream of valid-looking handshake records that never completes a
    /// `ClientHello`: the handshake header promises 65 535 bytes and the
    /// records carry zeros.
    fn endless_handshake() -> Vec<u8> {
        let mut bytes = Vec::new();
        for record in 0..8 {
            bytes.extend_from_slice(&[0x16, 0x03, 0x01, 0x40, 0x00]);
            let mut body = vec![0_u8; 16_384];
            if record == 0 {
                body[..4].copy_from_slice(&[0x01, 0x00, 0xff, 0xff]);
            }
            bytes.extend_from_slice(&body);
        }
        bytes
    }

    /// SJ149: the reader stops at its bound, however much a client sends
    /// that never becomes a whole hello, and says what it was: not a hello.
    #[tokio::test]
    async fn sj149_the_reader_stops_at_its_bound() {
        let stream = endless_handshake();
        let mut client = std::io::Cursor::new(stream.as_slice());
        let (seen, hello) = read_hello(&mut client, Vec::new(), Duration::from_secs(5)).await;
        assert_eq!(hello, Hello::Other);
        assert!(
            seen.len() >= MAX_HELLO_BYTES && seen.len() < MAX_HELLO_BYTES + 4096,
            "{} bytes were read",
            seen.len()
        );
    }

    #[test]
    fn a_server_name_matches_ignoring_case_and_a_trailing_dot() {
        assert!(names_match("API.example.org", "api.example.org"));
        assert!(names_match("api.example.org.", "api.example.org"));
        assert!(!names_match(
            "api.example.org.evil.example",
            "api.example.org"
        ));
        assert!(!names_match("xapi.example.org", "api.example.org"));
    }
}
