//! The two signals that stop an egress daemon.

use std::io;

use tokio::signal::unix::{signal, Signal, SignalKind};

/// SIGTERM and SIGINT, with their handlers already installed.
///
/// The handlers are installed when this value is made, not when it is waited
/// on. A daemon makes it before it binds a socket or prints a readiness line,
/// so a stop that arrives at any later time is held and leads to the graceful
/// shutdown, instead of killing the process by the signal's default action
/// and leaving its socket file behind. `docker stop` sends SIGTERM, so both
/// signals take the same path.
///
/// # Examples
///
/// ```
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> std::io::Result<()> {
/// let mut stop = stratum_egress::StopSignals::install()?;
/// // ... bind sockets here ...
/// # // Stop ourselves, to show that a signal sent before `wait` is held.
/// # let pid = std::process::id().to_string();
/// # std::process::Command::new("kill").args(["-TERM", &pid]).status()?;
/// stop.wait().await;
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct StopSignals {
    term: Signal,
    interrupt: Signal,
}

impl StopSignals {
    /// Installs the SIGTERM and SIGINT handlers. Call it inside a Tokio
    /// runtime, before the daemon becomes observable.
    ///
    /// # Errors
    ///
    /// When a handler cannot be registered.
    pub fn install() -> io::Result<Self> {
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    /// Resolves when SIGTERM or SIGINT has arrived since [`StopSignals::install`].
    ///
    /// Cancel-safe, so a server loop may select on it.
    pub async fn wait(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}
