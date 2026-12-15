//! `stratum-deploy check-node`: the host's answer to "who owns the node's port
//! right now?", asked by the operator's machine over `ssh`.
//!
//! A marker file written once cannot vouch for a later run: the node may have
//! restarted since, and another local user may have taken its port. So every
//! run of `stratum connect` runs this command on the host, as the operator's
//! own login, and reads the result from the command's own output. It needs no
//! root: the kernel's socket table in `/proc/net/tcp` and the node's `/readyz`
//! are readable by any user, and the account is looked up in `/etc/passwd`.
//!
//! The order is owner, then DID, then owner again, so that a socket that
//! appears while `/readyz` is being read is seen. The milliseconds between the
//! last of these checks and the operator's next request remain; the signed
//! request is good for 60 seconds, and no secret travels in it.

use stratum_node_config::exchange::node_check_reply;
use stratum_node_core::DidNostr;

use crate::claim::listener_owner;
use crate::error::DeployError;
use crate::facts::Facts;
use crate::names::valid_account;
use crate::node::NodeApi;

/// Runs the check and returns the line to print on success.
///
/// # Errors
///
/// [`DeployError`]: a refusal when the account is not a plain account, or
/// another user's socket answers the port, or the node reports another DID; a
/// failure when nothing answers.
pub fn check_node(
    facts: &dyn Facts,
    node: &dyn NodeApi,
    account: &str,
    port: u16,
    expect: DidNostr,
) -> Result<String, DeployError> {
    if !valid_account(account) {
        return Err(DeployError::refused(
            "the account name is not a plain account name",
        ));
    }
    listener_owner(facts, account, port)?;
    let ready = node
        .readyz()
        .map_err(|err| DeployError::failed(format!("the node did not answer: {err}")))?;
    if ready.node_did != expect {
        return Err(DeployError::refused(format!(
            "the node at 127.0.0.1:{port} reports {}, not the {expect} that was asked for. It is another node, or something else answers the port",
            ready.node_did
        )));
    }
    let uid = listener_owner(facts, account, port)?;
    Ok(node_check_reply(expect, uid))
}
