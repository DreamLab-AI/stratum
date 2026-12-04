//! A signed `PUT` sent in parts through the gate, so a scenario can hold
//! an upload's body while something else lands (E3a.6, E3a.21).

use std::io::{ErrorKind, Write as _};
use std::net::TcpStream;
use std::time::Duration;

use super::http::{self, Response};
use super::{random_bytes, Stack, Tenant};

/// How long an upload waits for its answer once the body is complete.
const ANSWER: Duration = Duration::from_secs(30);

/// An upload whose head and part of the body have been sent.
#[derive(Debug)]
pub(crate) struct Upload {
    stream: TcpStream,
    rest: Vec<u8>,
    target: String,
}

/// Starts a signed `PUT` of `len` random bytes to `target` as `tenant`,
/// sending the head and half the body.
pub(crate) fn start_upload(stack: &Stack, tenant: &Tenant, target: &str, len: usize) -> Upload {
    let body = random_bytes(len);
    let request = tenant.signed_request("PUT", target, Some((&body, "application/octet-stream")));
    let split = http::head_len(&request) + len / 2;
    let mut stream = TcpStream::connect(stack.gate()).expect("connect to the gate");
    stream.set_read_timeout(Some(ANSWER)).expect("read timeout");
    stream.write_all(&request[..split]).expect("send head");
    Upload {
        stream,
        rest: request[split..].to_vec(),
        target: target.to_owned(),
    }
}

impl Upload {
    /// Sends the next `n` bytes of the body, keeping at least one back, so
    /// the gate's idle timer restarts without the body completing.
    pub(crate) fn trickle(&mut self, n: usize) {
        let n = n.min(self.rest.len().saturating_sub(1));
        self.stream
            .write_all(&self.rest[..n])
            .expect("send part of the body");
        self.rest.drain(..n);
    }

    /// Whether the gate has answered, or closed, before the body is
    /// complete. Waits at most `wait` for a first byte.
    pub(crate) fn answered_early(&mut self, wait: Duration) -> bool {
        self.stream
            .set_read_timeout(Some(wait))
            .expect("read timeout");
        let mut byte = [0u8; 1];
        let early = match self.stream.peek(&mut byte) {
            Ok(_) => true,
            Err(err) => !matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        };
        self.stream
            .set_read_timeout(Some(ANSWER))
            .expect("read timeout");
        early
    }

    /// Sends the rest of the body and reads the answer.
    pub(crate) fn finish(mut self) -> (String, Response) {
        self.stream.write_all(&self.rest).expect("send the rest");
        let response =
            http::read_response(&mut self.stream, Vec::new()).expect("an answer to the upload");
        (self.target, response)
    }
}
