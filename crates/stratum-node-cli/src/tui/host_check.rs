//! The host-side check that `stratum tui --ssh` makes, the one
//! `stratum connect` makes: `stratum-deploy check-node`, run on the host over
//! ssh, confirms which account owns the node's loopback admin port and that
//! the node there reports the pinned DID (issue #157).
//!
//! It runs when the TUI connects, before the screen opens and before any
//! signed request, and again on every reconnect from the screen, before the
//! new forward is handed back. It is not repeated before each request:
//! between checks only the TU11 DID read covers a swap.
//!
//! The node account comes from where `stratum connect` gets it: `settled.json`
//! in the exchange directory (`--exchange`), which the host flow wrote. It is
//! read once, when the TUI connects, and must name the pinned node.
//!
//! From the screen the check runs with `BatchMode=yes`, so ssh fails instead
//! of asking a question over the screen, and what ssh writes to standard
//! error goes to the TUI's own sink, never to the screen. Every outcome but
//! exit status 0 with the exact expected reply is a refusal.

use stratum_node_config::exchange::{SettledFile, MAX_SETTLED_BYTES, SETTLED_FILE};
use stratum_node_core::DidNostr;

use crate::error::CliError;
use crate::ssh::{self, Prompting, Read, Remote, SshRemote, StderrSink};

/// What it takes to run the host check again: the host, the node account and
/// the admin port.
#[derive(Debug, Clone)]
pub(super) struct HostCheck {
    ssh: SshRemote,
    account: String,
    admin_port: u16,
}

impl HostCheck {
    /// Reads `settled.json` from the host, takes the node account from it,
    /// and makes the first check, for the node pinned as `pinned`. Used before
    /// the screen opens, so ssh may ask its questions on the ordinary
    /// terminal; its standard error goes to `sink`.
    ///
    /// # Errors
    /// A refusal when the host has not finished its flow, names another node,
    /// predates the check, or the check does not pass; the ssh errors of
    /// reading the file.
    pub(super) fn establish(
        ssh: SshRemote,
        sink: &StderrSink,
        admin_port: u16,
        destination: &str,
        pinned: DidNostr,
    ) -> Result<Self, CliError> {
        let ssh = ssh.on_screen(sink.clone(), Prompting::Allowed);
        let Read::Bytes(bytes) = Remote::Ssh(ssh.clone()).read(SETTLED_FILE, MAX_SETTLED_BYTES)?
        else {
            return Err(CliError::Refused(format!(
                "the host has not written {SETTLED_FILE}: its flow has not finished the restart \
                 stage, or it is an older version. No signed request was sent. Let the host \
                 flow finish (or run it again), then run stratum tui again"
            )));
        };
        let settled = SettledFile::from_bytes(&bytes)
            .map_err(|err| CliError::Refused(format!("{err}; nothing signed was sent")))?;
        if settled.node_did != pinned {
            return Err(CliError::Refused(format!(
                "{SETTLED_FILE} names node {}, not the pinned {pinned}. Nothing signed was sent",
                settled.node_did
            )));
        }
        let Some(account) = settled.node_account else {
            return Err(ssh::old_host_tui(destination));
        };
        ssh::check_account(&account)?;
        let check = Self {
            ssh,
            account,
            admin_port,
        };
        check.run(pinned)?;
        Ok(check)
    }

    /// The same check for use from the screen: ssh may not ask anything
    /// (`BatchMode=yes`) and its standard error goes to `sink`.
    pub(super) fn for_screen(mut self, sink: &StderrSink) -> Self {
        self.ssh = self.ssh.on_screen(sink.clone(), Prompting::Never);
        self
    }

    /// Asks the host now whether the node account alone owns the admin port
    /// and the node there is `pinned`.
    ///
    /// # Errors
    /// A refusal for every outcome but exit status 0 with the strict reply.
    pub(super) fn run(&self, pinned: DidNostr) -> Result<(), CliError> {
        Remote::Ssh(self.ssh.clone()).check_node(self.admin_port, &self.account, pinned)
    }
}
