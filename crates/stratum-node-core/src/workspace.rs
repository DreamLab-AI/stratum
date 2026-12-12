//! Wire shapes of the administrator's workspace slot routes (Step 3b-3):
//! the slot list, the wipe and the reinstatement.
//!
//! | Route | Request | Answer |
//! |---|---|---|
//! | `GET /api/v1/workspace/slots` | — | [`SlotListResponse`] |
//! | `POST /api/v1/members/{pk}/wipe-workspace` | [`WipeWorkspaceRequest`] | [`WipeWorkspaceResponse`] |
//! | `POST /api/v1/workspace/slots/{slot}/wipe` | [`WipeWorkspaceRequest`] | [`WipeWorkspaceResponse`] |
//! | `POST /api/v1/workspace/slots/{slot}/reinstate` | [`ReinstateSlotRequest`] | [`ReinstateSlotResponse`] |
//!
//! Request types deny unknown members and serialise their members in
//! declaration order, so a client signs exactly the bytes it sends.
//! Response types ignore members they do not name, so a newer node stays
//! readable by an older client. No type here carries the name of a file in
//! a slot except [`WipeBlockedEntry`], which names the one entry a wipe
//! stopped at.

use serde::{Deserialize, Serialize};

use crate::did::DidNostr;
use crate::id::OperationId;
use crate::installations::WorkspaceSlotState;

/// Serde for a key as 64 lower-case hex digits, as a slot's marker holds
/// it (never `did:nostr:` text).
mod hex_key {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::did::DidNostr;

    pub(super) fn serialize<S: Serializer>(key: &DidNostr, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&key.to_hex())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DidNostr, D::Error> {
        let text = String::deserialize(d)?;
        DidNostr::from_hex(&text).map_err(serde::de::Error::custom)
    }
}

/// The owner and generation a slot's marker names. The owner is written as
/// 64 hex digits, as the marker file holds it.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, MarkerView};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let hex = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
/// let marker = MarkerView { owner: DidNostr::from_hex(hex)?, generation: 3 };
/// let text = serde_json::to_string(&marker)?;
/// assert_eq!(text, format!(r#"{{"owner":"{hex}","generation":3}}"#));
/// assert_eq!(serde_json::from_str::<MarkerView>(&text)?, marker);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MarkerView {
    /// The owner the marker names, as 64 hex digits.
    #[serde(with = "hex_key")]
    pub owner: DidNostr,
    /// The owner's generation the marker names.
    pub generation: u64,
}

/// Why a slot is quarantined, and the marker seen when it was.
///
/// `cause` is one of the node's fixed names, for example `marker_mismatch`,
/// `marker_on_free_slot`, `marker_missing`, `not_mounted` or `not_empty`.
/// A client prints a name it does not know as it is.
///
/// # Examples
///
/// ```
/// use stratum_node_core::QuarantineView;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: QuarantineView = serde_json::from_str(r#"{"cause":"not_mounted","marker":null}"#)?;
/// assert_eq!(view.cause, "not_mounted");
/// assert!(view.marker.is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QuarantineView {
    /// The cause's fixed name.
    pub cause: String,
    /// The marker the slot held when it was quarantined; `null` when it
    /// had none.
    pub marker: Option<MarkerView>,
}

/// What the runner last reported about a slot: its marker, whether a wipe
/// has begun, and any filesystem problem.
///
/// `problem` is one of the runner's fixed names, for example `not_mounted`,
/// `not_ext4`, `wrong_owner`, `size_changed` or `marker_unreadable`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::SlotRunnerView;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let view: SlotRunnerView = serde_json::from_str(
///     r#"{"marker":null,"wiping":false,"problem":"not_mounted"}"#,
/// )?;
/// assert_eq!(view.problem.as_deref(), Some("not_mounted"));
/// assert!(!view.wiping);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotRunnerView {
    /// The marker's owner and generation; `null` when the slot has no
    /// marker, or one that names no owner.
    pub marker: Option<MarkerView>,
    /// Whether the marker records a wipe begun, or a wipe is running.
    pub wiping: bool,
    /// The filesystem or marker problem the runner sees; `null` for a
    /// healthy slot.
    pub problem: Option<String>,
}

/// One workspace slot as the administrator sees it: the store's row joined
/// with the runner's last report. Never the slot's contents.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{SlotEntry, WorkspaceSlotState};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let entry: SlotEntry = serde_json::from_str(
///     r#"{"slot":"slot0","state":"free","owner":null,"generation":null,
///         "total_bytes":1182793728,"usable_bytes":1077936128,"wipe_begun":false,
///         "quarantine":null,"runner":{"marker":null,"wiping":false,"problem":null}}"#,
/// )?;
/// assert_eq!(entry.state, WorkspaceSlotState::Free);
/// assert_eq!(entry.usable_bytes, Some(1_077_936_128));
/// assert!(entry.runner.is_some());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotEntry {
    /// The slot's name.
    pub slot: String,
    /// The slot's state in the store.
    pub state: WorkspaceSlotState,
    /// The owner the store holds for the slot; `null` for a free slot and
    /// for a quarantined slot whose data is not shown to be anyone's.
    pub owner: Option<DidNostr>,
    /// The owner's generation, with `owner`.
    pub generation: Option<u64>,
    /// The filesystem's size, in bytes, once measured.
    pub total_bytes: Option<u64>,
    /// The usable size, in bytes, once measured.
    pub usable_bytes: Option<u64>,
    /// Whether a wipe has begun and not finished.
    pub wipe_begun: bool,
    /// Why the slot is quarantined; `null` unless it is.
    pub quarantine: Option<QuarantineView>,
    /// The runner's last report of the slot; `null` when the controller
    /// has not read the runner since it started, or the runner does not
    /// list the slot.
    pub runner: Option<SlotRunnerView>,
}

/// The answer to `GET /api/v1/workspace/slots`: every slot the node has
/// recorded, by name.
///
/// # Examples
///
/// ```
/// use stratum_node_core::SlotListResponse;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let list: SlotListResponse = serde_json::from_str(r#"{"slots":[]}"#)?;
/// assert!(list.slots.is_empty());
/// assert_eq!(serde_json::to_string(&list)?, r#"{"slots":[]}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SlotListResponse {
    /// The slots, ordered by name.
    pub slots: Vec<SlotEntry>,
}

/// The body of `POST /api/v1/members/{pk}/wipe-workspace` and of
/// `POST /api/v1/workspace/slots/{slot}/wipe`.
///
/// On the members route, without `quarantined`, the slot is the member's
/// slot that waits for a wipe; `slot`, if given, must name it. With `slot`
/// and `quarantined: true` the named slot must be quarantined and the
/// member must be the owner it names. On the slot route the path names the
/// slot and `quarantined` must be `true`.
///
/// A wipe deletes every entry in the slot and cannot be undone. The
/// operation ID makes a resend return the first answer. `node` is the node
/// the request is addressed to: it is part of the signed body, so a
/// request captured on one node is refused (403 `forbidden`) by a node
/// with another identity that has the same administrator.
///
/// # Examples
///
/// ```
/// use stratum_node_core::WipeWorkspaceRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body: WipeWorkspaceRequest = serde_json::from_str(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"wipe-1"}"#
/// )?;
/// assert_eq!(body.slot, None);
/// assert!(!body.quarantined);
/// assert_eq!(
///     serde_json::to_string(&body)?,
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"wipe-1","slot":null,"quarantined":false}"#,
/// );
/// assert!(serde_json::from_str::<WipeWorkspaceRequest>(r#"{"operation_id":"x"}"#).is_err());
/// assert!(serde_json::from_str::<WipeWorkspaceRequest>(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"x","force":true}"#
/// ).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WipeWorkspaceRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
    /// The slot to wipe; optional on the members route for a slot that
    /// waits for a wipe.
    #[serde(default)]
    pub slot: Option<String>,
    /// Whether a quarantined slot may be wiped. Without it only a slot
    /// that waits for a wipe is.
    #[serde(default)]
    pub quarantined: bool,
}

/// The most characters a release's reason may hold.
pub const MAX_RELEASE_REASON_CHARS: usize = 200;

/// The body of `POST /api/v1/members/{pk}/release-workspace`: the node it
/// is addressed to, the operation ID and an optional reason.
///
/// The administrator's release of a removed or cancelled member's
/// workspace slot, before the grace ends: the slot goes to `wipe_pending`
/// and the wipe runs in the same request, so the answer is a
/// [`WipeWorkspaceResponse`]. Pod data is not touched. `reason`, if
/// given, is recorded in the `workspace.released` audit record; it must
/// be non-empty, at most [`MAX_RELEASE_REASON_CHARS`] characters and hold
/// no control character ([`release_reason_is_valid`]). `node` is part of
/// the signed body, as in [`WipeWorkspaceRequest`].
///
/// # Examples
///
/// ```
/// use stratum_node_core::ReleaseWorkspaceRequest;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let body: ReleaseWorkspaceRequest = serde_json::from_str(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"release-1"}"#,
/// )?;
/// assert_eq!(body.reason, None);
/// assert!(serde_json::from_str::<ReleaseWorkspaceRequest>(r#"{"operation_id":"x"}"#).is_err());
/// assert!(serde_json::from_str::<ReleaseWorkspaceRequest>(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"x","slot":"slot1"}"#
/// ).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseWorkspaceRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
    /// Why the slot is released, for the audit record; optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Whether `text` may be the reason of a [`ReleaseWorkspaceRequest`]: not
/// empty, at most [`MAX_RELEASE_REASON_CHARS`] characters, and no control
/// character or invisible formatting character (zero-width characters, the
/// soft hyphen, line and paragraph separators, byte order mark,
/// bidirectional marks, embeddings, overrides and isolates, and the tag
/// characters).
///
/// # Examples
///
/// ```
/// use stratum_node_core::release_reason_is_valid;
///
/// assert!(release_reason_is_valid("throwaway member"));
/// assert!(!release_reason_is_valid(""));
/// assert!(!release_reason_is_valid("two\nlines"));
/// assert!(!release_reason_is_valid("looks\u{202E}reversed"));
/// assert!(!release_reason_is_valid("zero\u{200B}width"));
/// assert!(!release_reason_is_valid("soft\u{AD}hyphen"));
/// assert!(!release_reason_is_valid("line\u{2028}separator"));
/// assert!(!release_reason_is_valid("tag\u{E0041}character"));
/// assert!(!release_reason_is_valid(&"x".repeat(201)));
/// ```
pub fn release_reason_is_valid(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= MAX_RELEASE_REASON_CHARS
        && !text
            .chars()
            .any(|c| c.is_control() || is_invisible_format(c))
}

/// Whether `c` is one of the invisible formatting characters that can make
/// a recorded line read other than it is: the soft hyphen U+00AD, the Arabic
/// letter mark U+061C, the zero-width and direction marks U+200B to U+200F,
/// the line and paragraph separators U+2028 and U+2029, the embeddings and
/// overrides U+202A to U+202E, the word joiner and invisible operators U+2060
/// to U+2064, the isolates U+2066 to U+2069, the byte order mark U+FEFF and
/// the tag block U+E0000 to U+E007F.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// The answer to a finished wipe: the slot, now free, and how many entries
/// the finishing run removed.
///
/// A wipe that was stopped and run again reports only the entries its last
/// run removed.
///
/// # Examples
///
/// ```
/// use stratum_node_core::WipeWorkspaceResponse;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let answer = WipeWorkspaceResponse { slot: "slot1".to_owned(), entries_removed: 1234 };
/// assert_eq!(serde_json::to_string(&answer)?, r#"{"slot":"slot1","entries_removed":1234}"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WipeWorkspaceResponse {
    /// The slot that was wiped.
    pub slot: String,
    /// The entries the finishing run removed.
    pub entries_removed: u64,
}

/// The body of `POST /api/v1/workspace/slots/{slot}/reinstate`: the node
/// it is addressed to and the operation ID.
///
/// `node` is part of the signed body, so a request captured on one node
/// is refused (403 `forbidden`) by a node with another identity that has
/// the same administrator.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{DidNostr, ReinstateSlotRequest};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let node = DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let body = ReinstateSlotRequest { node, operation_id: "reinstate-1".parse()? };
/// assert_eq!(
///     serde_json::to_string(&body)?,
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"reinstate-1"}"#,
/// );
/// assert!(serde_json::from_str::<ReinstateSlotRequest>(r#"{"operation_id":"x"}"#).is_err());
/// assert!(serde_json::from_str::<ReinstateSlotRequest>(
///     r#"{"node":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798","operation_id":"x","slot":"slot1"}"#
/// ).is_err());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReinstateSlotRequest {
    /// The node the request is addressed to.
    pub node: DidNostr,
    /// The administrator's operation ID.
    pub operation_id: OperationId,
}

/// The answer to a reinstatement: the slot, `assigned` again, and the
/// owner and generation it is assigned to.
///
/// # Examples
///
/// ```
/// use stratum_node_core::{ReinstateSlotResponse, WorkspaceSlotState};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let answer: ReinstateSlotResponse = serde_json::from_str(
///     r#"{"slot":"slot1","state":"assigned","generation":3,
///         "owner":"did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"}"#,
/// )?;
/// assert_eq!(answer.state, WorkspaceSlotState::Assigned);
/// assert_eq!(answer.generation, 3);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReinstateSlotResponse {
    /// The slot.
    pub slot: String,
    /// `assigned`.
    pub state: WorkspaceSlotState,
    /// The owner the slot is assigned to, as `did:nostr:` text.
    pub owner: DidNostr,
    /// The owner's generation.
    pub generation: u64,
}

/// One entry a wipe could not remove: each item of `error.errors` in a
/// `workspace_wipe_incomplete` answer.
///
/// `path` is relative to the slot's root, with bytes that are not UTF-8
/// written `\xNN`, and cut at 1024 bytes. `reason` is one of the wipe's
/// fixed names: `mount_point`, `mount_id_unavailable`, `not_owned`,
/// `changed`, `repair_unavailable` or `sync_failed`.
///
/// # Examples
///
/// ```
/// use stratum_node_core::WipeBlockedEntry;
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let entry: WipeBlockedEntry = serde_json::from_str(r#"{"path":"a/b","reason":"mount_point"}"#)?;
/// assert_eq!(entry.path, "a/b");
/// assert_eq!(entry.reason, "mount_point");
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WipeBlockedEntry {
    /// The entry, relative to the slot's root.
    pub path: String,
    /// Why the wipe stopped at it.
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::{
        release_reason_is_valid, MarkerView, QuarantineView, ReinstateSlotRequest,
        ReinstateSlotResponse, ReleaseWorkspaceRequest, SlotEntry, SlotListResponse,
        SlotRunnerView, WipeBlockedEntry, WipeWorkspaceRequest, WipeWorkspaceResponse,
    };
    use crate::did::DidNostr;
    use crate::installations::WorkspaceSlotState;

    const KEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

    fn key() -> DidNostr {
        DidNostr::from_hex(KEY).expect("a valid key")
    }

    fn entry() -> SlotEntry {
        SlotEntry {
            slot: "slot2".to_owned(),
            state: WorkspaceSlotState::Quarantined,
            owner: None,
            generation: None,
            total_bytes: Some(1_182_793_728),
            usable_bytes: Some(1_077_936_128),
            wipe_begun: false,
            quarantine: Some(QuarantineView {
                cause: "marker_on_free_slot".to_owned(),
                marker: Some(MarkerView {
                    owner: key(),
                    generation: 3,
                }),
            }),
            runner: Some(SlotRunnerView {
                marker: Some(MarkerView {
                    owner: key(),
                    generation: 3,
                }),
                wiping: false,
                problem: None,
            }),
        }
    }

    #[test]
    fn a_slot_list_round_trips_with_the_marker_owner_in_hex_and_the_row_owner_as_a_did() {
        let mut assigned = entry();
        assigned.state = WorkspaceSlotState::Assigned;
        assigned.owner = Some(key());
        assigned.generation = Some(3);
        assigned.quarantine = None;
        let list = SlotListResponse {
            slots: vec![entry(), assigned],
        };
        let text = serde_json::to_string(&list).expect("serialise");
        assert!(
            text.contains(&format!(r#""marker":{{"owner":"{KEY}","generation":3}}"#)),
            "the marker's owner is 64 hex digits: {text}"
        );
        assert!(
            text.contains(&format!(r#""owner":"did:nostr:{KEY}","generation":3"#)),
            "the row's owner is did:nostr text: {text}"
        );
        let back: SlotListResponse = serde_json::from_str(&text).expect("parse");
        assert_eq!(back, list, "round trip");
    }

    #[test]
    fn a_marker_owner_written_as_a_did_is_refused() {
        let text = format!(r#"{{"owner":"did:nostr:{KEY}","generation":1}}"#);
        assert!(
            serde_json::from_str::<MarkerView>(&text).is_err(),
            "a marker's owner is hex, never did:nostr text"
        );
    }

    #[test]
    fn answers_ignore_members_they_do_not_name() {
        let text = r#"{"slots":[{"slot":"slot0","state":"free","owner":null,"generation":null,
                "total_bytes":null,"usable_bytes":null,"wipe_begun":false,"quarantine":null,
                "runner":null,"added_later":1}],"more":true}"#;
        let list: SlotListResponse = serde_json::from_str(text).expect("a newer node's answer");
        assert_eq!(list.slots.len(), 1, "one slot");
        let wiped: WipeWorkspaceResponse =
            serde_json::from_str(r#"{"slot":"slot1","entries_removed":2,"took_ms":9}"#)
                .expect("a newer node's answer");
        assert_eq!(wiped.entries_removed, 2, "entries");
        let blocked: WipeBlockedEntry =
            serde_json::from_str(r#"{"path":"a","reason":"not_owned","inode":7}"#)
                .expect("a newer node's answer");
        assert_eq!(blocked.reason, "not_owned", "reason");
    }

    #[test]
    fn the_wipe_request_denies_unknown_members_and_defaults_the_optional_ones() {
        let node = format!(r#""node":"did:nostr:{KEY}""#);
        let minimal: WipeWorkspaceRequest =
            serde_json::from_str(&format!(r#"{{{node},"operation_id":"w-1"}}"#)).expect("minimal");
        assert_eq!(minimal.node, key(), "node");
        assert_eq!(minimal.slot, None, "slot defaults to none");
        assert!(!minimal.quarantined, "quarantined defaults to false");
        let full: WipeWorkspaceRequest = serde_json::from_str(&format!(
            r#"{{{node},"operation_id":"w-2","slot":"slot2","quarantined":true}}"#
        ))
        .expect("full");
        assert_eq!(full.slot.as_deref(), Some("slot2"), "slot");
        assert!(full.quarantined, "quarantined");
        let text = serde_json::to_string(&full).expect("serialise");
        assert!(
            text.starts_with(&format!("{{{node},")),
            "node first: {text}"
        );
        assert_eq!(
            serde_json::from_str::<WipeWorkspaceRequest>(&text).expect("parse"),
            full,
            "round trip"
        );
        for refused in [
            format!(r#"{{{node},"operation_id":"w-3","quarantine":true}}"#),
            format!(r#"{{{node},"operation_id":"w-3","slot":"slot1","owner":"x"}}"#),
            format!(r#"{{{node},"slot":"slot1"}}"#),
            format!(r#"{{{node},"operation_id":"w-3","quarantined":"yes"}}"#),
            // The node is required: a body without it could be replayed
            // against any node with the same administrator.
            r#"{"operation_id":"w-3"}"#.to_owned(),
            r#"{"node":"did:nostr:xyz","operation_id":"w-3"}"#.to_owned(),
        ] {
            assert!(
                serde_json::from_str::<WipeWorkspaceRequest>(&refused).is_err(),
                "refused: {refused}"
            );
        }
    }

    #[test]
    fn the_release_request_keeps_its_reason_optional_and_bounds_it() {
        let node = format!(r#""node":"did:nostr:{KEY}""#);
        let minimal: ReleaseWorkspaceRequest =
            serde_json::from_str(&format!(r#"{{{node},"operation_id":"r-1"}}"#)).expect("minimal");
        assert_eq!(minimal.reason, None, "reason defaults to none");
        let text = serde_json::to_string(&minimal).expect("serialise");
        assert!(
            !text.contains("reason"),
            "an absent reason is not written: {text}"
        );
        let full: ReleaseWorkspaceRequest = serde_json::from_str(&format!(
            r#"{{{node},"operation_id":"r-2","reason":"throwaway member"}}"#
        ))
        .expect("full");
        assert_eq!(full.reason.as_deref(), Some("throwaway member"));
        let text = serde_json::to_string(&full).expect("serialise");
        assert_eq!(
            serde_json::from_str::<ReleaseWorkspaceRequest>(&text).expect("parse"),
            full,
            "round trip"
        );
        for refused in [
            format!(r#"{{{node},"operation_id":"r-3","slot":"slot1"}}"#),
            format!(r#"{{{node},"operation_id":"r-3","quarantined":true}}"#),
            r#"{"operation_id":"r-3"}"#.to_owned(),
        ] {
            assert!(
                serde_json::from_str::<ReleaseWorkspaceRequest>(&refused).is_err(),
                "refused: {refused}"
            );
        }
        assert!(release_reason_is_valid("a"));
        assert!(
            release_reason_is_valid(&"é".repeat(200)),
            "counted in characters"
        );
        assert!(!release_reason_is_valid(&"é".repeat(201)));
        assert!(!release_reason_is_valid(""));
        assert!(!release_reason_is_valid("tab\there"));
        for hidden in [
            "a\u{200B}b",
            "a\u{200F}b",
            "a\u{202A}b",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{2069}b",
            "a\u{2060}b",
            "a\u{FEFF}b",
            "a\u{00AD}b",
            "a\u{061C}b",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{E0000}b",
            "a\u{E0041}b",
            "a\u{E007F}b",
        ] {
            assert!(!release_reason_is_valid(hidden), "{hidden:?}");
        }
        assert!(
            release_reason_is_valid("naïve café – ok"),
            "ordinary accents pass"
        );
    }

    #[test]
    fn the_reinstate_request_denies_unknown_members_and_its_answer_round_trips() {
        let node = format!(r#""node":"did:nostr:{KEY}""#);
        let body: ReinstateSlotRequest =
            serde_json::from_str(&format!(r#"{{{node},"operation_id":"r-1"}}"#)).expect("body");
        assert_eq!(body.operation_id.as_str(), "r-1", "operation id");
        assert_eq!(body.node, key(), "node");
        assert!(
            serde_json::from_str::<ReinstateSlotRequest>(&format!(
                r#"{{{node},"operation_id":"r-1","quarantined":true}}"#
            ))
            .is_err(),
            "an unknown member is refused"
        );
        assert!(
            serde_json::from_str::<ReinstateSlotRequest>(r#"{"operation_id":"r-1"}"#).is_err(),
            "the node is required"
        );
        let answer = ReinstateSlotResponse {
            slot: "slot1".to_owned(),
            state: WorkspaceSlotState::Assigned,
            owner: key(),
            generation: 3,
        };
        let text = serde_json::to_string(&answer).expect("serialise");
        assert_eq!(
            text,
            format!(
                r#"{{"slot":"slot1","state":"assigned","owner":"did:nostr:{KEY}","generation":3}}"#
            ),
            "wire form"
        );
        assert_eq!(
            serde_json::from_str::<ReinstateSlotResponse>(&text).expect("parse"),
            answer,
            "round trip"
        );
    }
}
