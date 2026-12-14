//! The question each operation asks before it changes anything, as pure
//! functions of the operation's own data.
//!
//! The command line asks these on the terminal and a terminal UI shows the
//! same words in its own dialogue, so a warning cannot differ between the
//! two (TU6). Anything that came from the node or the operator's arguments
//! is passed through [`sanitize`] where it is free text.

use stratum_node_core::{DidNostr, FederationDirection};

use crate::output::sanitize;

/// `member suspend`.
pub(crate) fn suspend_question(member: &DidNostr) -> String {
    format!(
        "suspend member {member}? Every signed request by them, and every signed request to \
         their pod, will be refused until they are resumed"
    )
}

/// `member resume`.
pub(crate) fn resume_question(member: &DidNostr) -> String {
    format!(
        "resume member {member}? Their access, and access to their pod, works again; an \
         archive taken during this suspension no longer counts for removal"
    )
}

/// `member archive`.
pub(crate) fn archive_question(member: &DidNostr) -> String {
    format!(
        "archive the pod of suspended member {member}? Writes to every pod pause while the \
         node reads it"
    )
}

/// `member remove`, when the node must hold an archive from this suspension.
pub(crate) fn remove_question(member: &DidNostr) -> String {
    format!(
        "remove suspended member {member}? Their slot is freed and their pod becomes \
         unreachable; the node requires an archive from this suspension"
    )
}

/// `member remove --no-archive`: the signed waiver.
pub(crate) fn remove_waiver_question(member: &DidNostr) -> String {
    format!(
        "remove suspended member {member} WITHOUT an archive? Their slot is freed and \
         their pod becomes unreachable; the waiver is signed and recorded"
    )
}

/// `member repair` and `member cancel`: `action` is the command's word.
pub(crate) fn member_action_question(action: &str, member: &DidNostr) -> String {
    format!("{action} member {member}?")
}

/// `backup delete`.
pub(crate) fn backup_delete_question(name: &str, node: &DidNostr) -> String {
    format!(
        "delete backup {} on node {node}? This is permanent: keep a copy off the node first.",
        sanitize(name)
    )
}

/// `federation release-hold`.
pub(crate) fn release_hold_question(node: &DidNostr) -> String {
    format!("release the restore hold on node {node}? Only once the original node is gone.")
}

/// `federation peer add`.
pub(crate) fn add_peer_question(
    peer: &DidNostr,
    relay_url: &str,
    directions: FederationDirection,
) -> String {
    format!(
        "trust federation peer {peer} via {} ({})?",
        sanitize(relay_url),
        directions.as_str()
    )
}

/// `federation peer withdraw`.
pub(crate) fn withdraw_peer_question(peer: &DidNostr) -> String {
    format!("withdraw trust from federation peer {peer}?")
}

/// `federation send`.
pub(crate) fn send_question(kind: u16, peer: &DidNostr) -> String {
    format!("send kind {kind} federation message to {peer}?")
}

/// `member wipe-workspace` and `workspace wipe`: `subject` names what goes.
pub(crate) fn wipe_question(subject: &str) -> String {
    format!(
        "wipe {subject}? Every file in it is deleted. This cannot be undone, and a workspace is \
         in no backup"
    )
}

/// `workspace reinstate`.
pub(crate) fn reinstate_question(slot: &str) -> String {
    format!(
        "reinstate {slot}? The owner its marker names gets the slot back with its contents as \
         they are"
    )
}
