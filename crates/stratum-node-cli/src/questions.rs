//! The question each operation asks before it changes anything, as pure
//! functions of the operation's own data.
//!
//! The command line asks these on the terminal and a terminal UI shows the
//! same words in its own dialogue, so a warning cannot differ between the
//! two (TU6). A name that came from the node (a backup name, a relay URL) is
//! passed through [`sanitize`]. The subject of a wipe and the slot of a
//! reinstatement are the operator's own arguments, checked by the command
//! before the question is made, and are shown as given.
//!
//! The notices an operation prints outside its question are here too, so a
//! front end that shows the question can show the same warnings.

use stratum_node_core::{DidNostr, FederationDirection, SlotListResponse};

use crate::lifecycle::RemoveOptions;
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

/// What `remove` prints about grants other members hold for the key, after
/// the member is removed.
pub(crate) const GRANTS_NOTICE: &str =
    "other members' ACLs that name this key are not changed: the node \
     cannot read them. If this key is admitted again, it regains whatever access those ACLs still \
     give it; members withdraw such grants themselves";

/// What `remove --no-archive` prints about the waiver, before it sends.
pub(crate) const WAIVER_NOTICE: &str =
    "this removes the member WITHOUT an archive of their pod: the waiver \
     is part of the signed request, and the node records who waived it";

/// The notice `member remove` prints before it sends: the waiver's, when
/// the archive is waived.
pub(crate) fn remove_notice_before(options: &RemoveOptions) -> Option<&'static str> {
    (!options.require_archive).then_some(WAIVER_NOTICE)
}

/// The notice `member remove` prints after it succeeds.
pub(crate) fn remove_notice_after() -> &'static str {
    GRANTS_NOTICE
}

/// What `member wipe-workspace --quarantined` shows before it asks: what
/// the node holds about the slot, so the administrator decides after
/// reading whom the marker names.
pub(crate) fn quarantine_note(list: &SlotListResponse, slot: &str) -> String {
    match list.slots.iter().find(|entry| entry.slot == slot) {
        Some(entry) => crate::workspace::describe_slot(entry),
        None => {
            format!("{slot} is not among the slots the node has recorded; the node will refuse")
        }
    }
}
