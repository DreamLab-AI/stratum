//! A `ureq` connector that dials a Unix socket instead of a TCP address.
//!
//! `stratum connect` reaches the node's loopback admin API through an
//! `ssh -L <socket>:127.0.0.1:<port>` forward that ends in a socket inside a
//! private directory, so no other local user can bind or reach it. The
//! requests are the client's ordinary ones: the URL and the `Host` header stay
//! `http://127.0.0.1:<port>`, so signed URLs equal the host's own admin URL.
//! The connector ignores the resolved address; it is the only link in its
//! chain, so nothing can be sent anywhere else.

use std::io::{self, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
};

/// Dials `path` for every request.
#[derive(Debug)]
pub(crate) struct UnixConnector {
    path: PathBuf,
}

impl UnixConnector {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl<In: Transport> Connector<In> for UnixConnector {
    type Out = UnixTransport;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        if chained.is_some() || details.needs_tls() {
            return Err(io::Error::other("the forward carries plain http and nothing else").into());
        }
        let stream = UnixStream::connect(&self.path)?;
        Ok(Some(UnixTransport {
            stream,
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
        }))
    }
}

/// An open connection to the forward's socket.
#[derive(Debug)]
pub(crate) struct UnixTransport {
    stream: UnixStream,
    buffers: LazyBuffers,
}

fn timed_out(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

impl Transport for UnixTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = timeout.for_write();
        self.stream
            .set_write_timeout(timeout.not_zero().map(|t| *t))?;
        let output = &self.buffers.output()[..amount];
        match self.stream.write_all(output) {
            Err(err) if timed_out(&err) => Err(ureq::Error::Timeout(timeout.reason)),
            other => other.map_err(Into::into),
        }
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let timeout = timeout.for_read();
        self.stream
            .set_read_timeout(timeout.not_zero().map(|t| *t))?;
        let input = self.buffers.input_append_buf();
        let amount = match self.stream.read(input) {
            Err(err) if timed_out(&err) => return Err(ureq::Error::Timeout(timeout.reason)),
            other => other?,
        };
        self.buffers.input_appended(amount);
        Ok(amount > 0)
    }

    fn is_open(&mut self) -> bool {
        // A request is one connection (the agent keeps none idle).
        true
    }
}
