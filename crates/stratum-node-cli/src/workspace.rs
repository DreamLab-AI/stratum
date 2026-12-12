//! `stratum workspace list|reinstate`, `stratum member wipe-workspace` and
//! `stratum member release-workspace`: the administrator's commands for
//! workspace slots, on the loopback API.

use std::fmt::Write as _;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value as Json};
use stratum_node_core::{
    release_reason_is_valid, DidNostr, ErrorCode, MarkerView, MemberState, NostrSecretKey,
    ReinstateSlotRequest, ReinstateSlotResponse, ReleaseWorkspaceRequest, SlotEntry,
    SlotListResponse, UnixTime, WipeBlockedEntry, WipeWorkspaceRequest, WipeWorkspaceResponse,
    WorkspaceSlotState, MAX_RELEASE_REASON_CHARS,
};

use crate::client::{Client, Response};
use crate::error::CliError;
use crate::exit;
use crate::lifecycle::read_member;
use crate::output::sanitize;
use crate::session::{operation_id, readyz, to_body, Confirmation, Session};

/// The members route; a member's wipe is `MEMBERS/<pk>/wipe-workspace`.
const MEMBERS: &str = "/api/v1/members";
/// The slots route; each slot is `SLOTS/<slot>`.
const SLOTS: &str = "/api/v1/workspace/slots";

/// The time allowed for a wipe request: 40 minutes.
///
/// The node holds the request while its runner deletes the slot's contents,
/// for at most 30 minutes, and then answers; the client waits ten minutes
/// longer so that it reads that answer rather than giving up first. If the
/// wait still runs out, sending the same request again (the same
/// `--operation-id`) attaches to the wipe that is running.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::WIPE_REQUEST_TIMEOUT;
///
/// assert!(WIPE_REQUEST_TIMEOUT.as_secs() > 30 * 60);
/// ```
pub const WIPE_REQUEST_TIMEOUT: Duration = Duration::from_secs(40 * 60);

/// Options for [`Session::member_wipe_workspace`].
///
/// The three forms of the command:
///
/// | Command line | `member` | `slot` | `quarantined` |
/// |---|---|---|---|
/// | `member wipe-workspace <did> [--slot <slot>]` | `Some` | optional | `false` |
/// | `member wipe-workspace <did> --slot <slot> --quarantined` | `Some` | `Some` | `true` |
/// | `member wipe-workspace --slot <slot> --quarantined` | `None` | `Some` | `true` |
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, WipeWorkspaceOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // `stratum member wipe-workspace <did> --yes`: the slot that waits for a
/// // wipe after the member was removed and purged.
/// let options = WipeWorkspaceOptions {
///     member: Some(
///         "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798".parse()?,
///     ),
///     slot: None,
///     quarantined: false,
///     operation_id: Some("wipe-2026-12-05".to_owned()),
///     confirmation: Confirmation::Assumed,
/// };
/// assert!(!options.quarantined);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct WipeWorkspaceOptions {
    /// The member whose slot is wiped (`<did>`). `None` only for a
    /// quarantined slot, whose marker may name no member at all.
    pub member: Option<DidNostr>,
    /// The slot (`--slot`), such as `slot1`. Optional for a member's slot
    /// that waits for a wipe; required with `quarantined`.
    pub slot: Option<String>,
    /// Wipe a `quarantined` slot (`--quarantined`) instead of one that is
    /// `wipe_pending`.
    pub quarantined: bool,
    /// The operation ID; random when `None`.
    pub operation_id: Option<String>,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// Options for [`Session::member_release_workspace`].
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, ReleaseWorkspaceOptions};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // `stratum member release-workspace <did> --reason "throwaway member" --yes`
/// let options = ReleaseWorkspaceOptions {
///     member: "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
///         .parse()?,
///     reason: Some("throwaway member".to_owned()),
///     operation_id: None,
///     confirmation: Confirmation::Assumed,
/// };
/// assert_eq!(options.reason.as_deref(), Some("throwaway member"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ReleaseWorkspaceOptions {
    /// The removed or cancelled member whose slot is released (`<did>`).
    pub member: DidNostr,
    /// Why, for the node's audit record (`--reason`); at most
    /// [`MAX_RELEASE_REASON_CHARS`] characters, no control or invisible formatting
    /// character ([`release_reason_is_valid`]).
    pub reason: Option<String>,
    /// The operation ID; random when `None`.
    pub operation_id: Option<String>,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// The route and body of one wipe.
struct WipeTarget {
    /// The request path.
    path: String,
    /// What is wiped, for the question and the notes.
    subject: String,
    /// The flags a retry must repeat so that its body is identical.
    retry_flags: String,
}

impl Session {
    /// `stratum member wipe-workspace [<did>] [--slot <slot>]
    /// [--quarantined] [--yes]`: deletes everything in a workspace slot and
    /// frees it. Asks first. Signed.
    ///
    /// With a member and without `--quarantined`, sends
    /// `POST /api/v1/members/<pk>/wipe-workspace`: the node wipes the slot
    /// that member left `wipe_pending` when they were removed and purged.
    /// With `--slot <slot> --quarantined` it wipes a `quarantined` slot: on
    /// the same route when a member is named (the slot's kept owner, or the
    /// owner its marker names), and on
    /// `POST /api/v1/workspace/slots/<slot>/wipe` when none is, since a
    /// quarantined slot may name nobody. Before asking about a quarantined
    /// slot the client reads the slot list and shows why it is quarantined
    /// and whom its marker names.
    ///
    /// The body is core's [`WipeWorkspaceRequest`], addressed to the node
    /// `/readyz` names, so the signed request is of no use against another
    /// node with the same administrator. The request is allowed
    /// [`WIPE_REQUEST_TIMEOUT`]. A wipe cannot be undone; a workspace is not
    /// in any backup.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a missing member without `--slot` and
    /// `--quarantined`, `--quarantined` without `--slot`, or a slot name
    /// that is not `slot` and one to three digits;
    /// [`CliError::NotConfirmed`]; [`CliError::Refused`] when the answer
    /// names another slot; and key, transport, protocol and server errors:
    /// `conflict` (the slot is in no state that can be wiped, or a wipe of
    /// it is running), `workspace_in_use`, `workspace_mismatch`,
    /// `workspace_wipe_incomplete` (its details name each blocked entry) and
    /// `runner_unavailable` (the wipe may still be running: send the same
    /// request again).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{Confirmation, Output, OutputFormat, Session, WipeWorkspaceOptions};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some("operator.nsec".into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// // `stratum member wipe-workspace --slot slot2 --quarantined`
    /// session.member_wipe_workspace(&WipeWorkspaceOptions {
    ///     member: None,
    ///     slot: Some("slot2".to_owned()),
    ///     quarantined: true,
    ///     operation_id: None,
    ///     confirmation: Confirmation::Prompt,
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn member_wipe_workspace(&self, options: &WipeWorkspaceOptions) -> Result<u8, CliError> {
        let target = wipe_target(options)?;
        let operation_id = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        if options.quarantined {
            if let Some(slot) = options.slot.as_deref() {
                self.note_quarantined(&client, &key, slot)?;
            }
        }
        let question = format!(
            "wipe {}? Every file in it is deleted. This cannot be undone, and a workspace is in \
             no backup",
            target.subject
        );
        if !self.confirmed(&question, options.confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id \
             {operation_id}{}: the retry must send the same request)",
            target.retry_flags
        ))?;
        self.output().note(&format!(
            "wiping {}; the node may hold the request for up to 30 minutes",
            target.subject
        ))?;
        let body = to_body(&WipeWorkspaceRequest {
            node: ready.node_did,
            operation_id: operation_id.clone(),
            slot: match options.member {
                Some(_) => options.slot.clone(),
                // The slot route names the slot in its path.
                None => None,
            },
            quarantined: options.quarantined,
        })?;
        let response = client.post_with_timeout(&target.path, &body, &key, WIPE_REQUEST_TIMEOUT)?;
        let (answer, _raw): (WipeWorkspaceResponse, Json) = slot_answer(response)?;
        if let Some(asked) = options.slot.as_deref() {
            if answer.slot != asked {
                return Err(CliError::Refused(format!(
                    "asked to wipe {asked}, the node answered for {}",
                    sanitize(&answer.slot)
                )));
            }
        }
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "did": options.member,
            "slot": answer.slot,
            "quarantined": options.quarantined,
            "entries_removed": answer.entries_removed,
        }))?;
        self.output().line(&format!(
            "wiped {}: {} entries removed",
            sanitize(&answer.slot),
            answer.entries_removed
        ))?;
        Ok(exit::OK)
    }

    /// `stratum member release-workspace <did> [--reason <text>] [--yes]`:
    /// frees a removed or cancelled member's workspace slot before the
    /// grace ends, by deleting everything in it. Asks first. Signed.
    ///
    /// Reads the member first and refuses, before asking, one that is not
    /// `removed` or `cancelled`. Then sends
    /// `POST /api/v1/members/<pk>/release-workspace`, which moves the
    /// member's slot to `wipe_pending` and wipes it in the same request: the
    /// slot is free when the answer comes. The member's pod data, row and
    /// purge time are not touched; the pod data stays until `stratumd
    /// purge`. If the request is lost or the node stops part-way, the slot
    /// waits for its wipe, and the same command again, or `member
    /// wipe-workspace <did>`, finishes it.
    ///
    /// The body is core's [`ReleaseWorkspaceRequest`], addressed to the
    /// node `/readyz` names. The request is allowed
    /// [`WIPE_REQUEST_TIMEOUT`]. It cannot be undone; a workspace is not in
    /// any backup.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a reason that is empty, too long or holds a
    /// control character; [`CliError::Refused`] for a member that has not
    /// left, or an answer for no slot; [`CliError::NotConfirmed`]; and key,
    /// transport, protocol and server errors: `not_found` (no such member),
    /// `conflict` (the member holds no slot to release), `workspace_in_use`,
    /// `workspace_mismatch`, `workspace_wipe_incomplete` and
    /// `runner_unavailable` (send the same request again).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{Confirmation, Output, OutputFormat, ReleaseWorkspaceOptions, Session};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some("operator.nsec".into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// session.member_release_workspace(&ReleaseWorkspaceOptions {
    ///     member: "did:nostr:79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
    ///         .parse()?,
    ///     reason: None,
    ///     operation_id: None,
    ///     confirmation: Confirmation::Prompt,
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn member_release_workspace(
        &self,
        options: &ReleaseWorkspaceOptions,
    ) -> Result<u8, CliError> {
        if let Some(reason) = options.reason.as_deref() {
            if !release_reason_is_valid(reason) {
                return Err(CliError::Usage(format!(
                    "--reason must be 1 to {MAX_RELEASE_REASON_CHARS} characters with no control \
                     or invisible formatting character"
                )));
            }
        }
        let operation_id = operation_id(options.operation_id.as_deref())?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let (view, _raw) = read_member(&client, &key, &options.member)?;
        if !matches!(view.state, MemberState::Removed | MemberState::Cancelled) {
            return Err(CliError::Refused(format!(
                "{} is {}: only a removed or cancelled member's workspace can be released; \
                 suspend and remove the member first",
                options.member, view.state
            )));
        }
        let question = release_question(&options.member, view.purge_not_before);
        if !self.confirmed(&question, options.confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        let reason_flag = options
            .reason
            .as_deref()
            .map(|reason| format!(" --reason {}", shell_quote(reason)))
            .unwrap_or_default();
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id \
             {operation_id}{reason_flag}: the retry must send the same request)"
        ))?;
        self.output().note(&format!(
            "releasing and wiping {}'s workspace; the node may hold the request for up to 30 \
             minutes",
            options.member
        ))?;
        let body = to_body(&ReleaseWorkspaceRequest {
            node: ready.node_did,
            operation_id: operation_id.clone(),
            reason: options.reason.clone(),
        })?;
        let path = format!("{MEMBERS}/{}/release-workspace", options.member.to_hex());
        let response = client.post_with_timeout(&path, &body, &key, WIPE_REQUEST_TIMEOUT)?;
        let (answer, _raw): (WipeWorkspaceResponse, Json) = slot_answer(response)?;
        check_slot_name(&answer.slot).map_err(|_| {
            CliError::Refused(format!(
                "the node answered for {}, which is not a slot name",
                sanitize(&answer.slot)
            ))
        })?;
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "did": options.member,
            "slot": answer.slot,
            "reason": options.reason,
            "entries_removed": answer.entries_removed,
        }))?;
        self.output().line(&format!(
            "released and wiped {}: {} entries removed; {}'s pod data is kept until `stratumd \
             purge`",
            sanitize(&answer.slot),
            answer.entries_removed,
            options.member
        ))?;
        Ok(exit::OK)
    }

    /// `stratum workspace list`: lists every workspace slot the node has
    /// recorded. Signed.
    ///
    /// Sends `GET /api/v1/workspace/slots`. Prints one line per slot: the
    /// slot, its state, owner, generation and usable size; for a
    /// quarantined slot the cause and whom its marker named; what the node's
    /// runner last reported (the marker beside the slot, a problem, a wipe
    /// in progress), or that the runner has not been read since the node
    /// started; and `wipe begun` for a slot whose wipe started and has not
    /// finished. Under `--json`, prints the node's answer.
    ///
    /// # Errors
    ///
    /// Key, transport, protocol and server errors.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{Output, OutputFormat, Session};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some("operator.nsec".into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// let _exit_code = session.workspace_list()?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn workspace_list(&self) -> Result<u8, CliError> {
        let key = self.key()?;
        let client = self.client()?;
        let (list, raw) = read_slots(&client, &key)?;
        self.output().json(&raw)?;
        if list.slots.is_empty() {
            self.output().line("no workspace slots")?;
        }
        for entry in &list.slots {
            self.output().line(&describe_slot(entry))?;
        }
        Ok(exit::OK)
    }

    /// `stratum workspace reinstate <slot> [--yes]`: returns a `quarantined`
    /// slot to the owner its marker names. Asks first. Signed.
    ///
    /// Sends `POST /api/v1/workspace/slots/<slot>/reinstate` with core's
    /// [`ReinstateSlotRequest`], addressed to the node `/readyz` names. The
    /// node agrees only when the marker beside
    /// the slot names the owner and generation the slot was quarantined
    /// with, its runner reports no problem and no wipe, and that owner still
    /// holds a membership in that generation. Nothing in the slot is
    /// changed. This is how a slot that was unmounted at boot is given back
    /// once root has mounted it again.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a slot name that is not `slot` and one to
    /// three digits; [`CliError::NotConfirmed`]; [`CliError::Refused`] when
    /// the answer names another slot or a state other than `assigned`; and
    /// key, transport, protocol and server errors (`workspace_mismatch`
    /// when the marker or the filesystem does not match, `conflict` for a
    /// slot that is not quarantined, `runner_unavailable`).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use stratum_node_cli::{Confirmation, Output, OutputFormat, Session};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let session = Session::new(
    ///     "http://127.0.0.1:7460".parse()?,
    ///     Some("operator.nsec".into()),
    ///     Output::new(OutputFormat::Human),
    /// );
    /// session.workspace_reinstate("slot1", None, Confirmation::Prompt)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn workspace_reinstate(
        &self,
        slot: &str,
        operation_id_arg: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        check_slot_name(slot)?;
        let operation_id = operation_id(operation_id_arg)?;
        let key = self.key()?;
        let client = self.client()?;
        let ready = readyz(&client)?;
        let question = format!(
            "reinstate {slot}? The owner its marker names gets the slot back with its contents \
             as they are"
        );
        if !self.confirmed(&question, confirmation)? {
            return Err(CliError::NotConfirmed);
        }
        self.output().note(&format!(
            "operation id: {operation_id} (to retry after a lost response, pass --operation-id \
             {operation_id}: the retry must send the same request)"
        ))?;
        let body = to_body(&ReinstateSlotRequest {
            node: ready.node_did,
            operation_id: operation_id.clone(),
        })?;
        let path = format!("{SLOTS}/{slot}/reinstate");
        let response = client.post(&path, &body, Some(&key))?;
        let (answer, _raw): (ReinstateSlotResponse, Json) = slot_answer(response)?;
        if answer.slot != slot || answer.state != WorkspaceSlotState::Assigned {
            return Err(CliError::Refused(format!(
                "asked to reinstate {slot}, the node reports {} as {}",
                sanitize(&answer.slot),
                answer.state
            )));
        }
        self.output().json(&json!({
            "operation_id": operation_id.as_str(),
            "slot": answer.slot,
            "state": answer.state,
            "owner": answer.owner,
            "generation": answer.generation,
        }))?;
        self.output().line(&format!(
            "{} is assigned to {} generation {}",
            sanitize(&answer.slot),
            answer.owner,
            answer.generation
        ))?;
        Ok(exit::OK)
    }

    /// Before a quarantined slot is wiped, shows what the node holds about
    /// it: the administrator decides after reading whom the marker names.
    fn note_quarantined(
        &self,
        client: &Client,
        key: &NostrSecretKey,
        slot: &str,
    ) -> Result<(), CliError> {
        let (list, _raw) = read_slots(client, key)?;
        match list.slots.iter().find(|entry| entry.slot == slot) {
            Some(entry) => self.output().note(&describe_slot(entry)),
            None => self.output().note(&format!(
                "{slot} is not among the slots the node has recorded; the node will refuse"
            )),
        }
    }
}

/// `text` as one shell word, in single quotes, so a retry line printed for
/// a reason holding `$`, backticks or quotes can be pasted as it is.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The question `member release-workspace` asks before it deletes: whose
/// files go, when the pod data may be purged, and that nothing brings them
/// back.
fn release_question(member: &DidNostr, purge_not_before: Option<UnixTime>) -> String {
    let not_before = purge_not_before.map_or_else(
        || "no purge time recorded".to_owned(),
        |at| format!("purge not before unix time {at}"),
    );
    format!(
        "This deletes {member}'s workspace files now ({not_before}). Pod data is kept until \
         `stratumd purge`. This cannot be undone."
    )
}

/// Checks the options of a wipe and gives its route.
fn wipe_target(options: &WipeWorkspaceOptions) -> Result<WipeTarget, CliError> {
    if let Some(slot) = options.slot.as_deref() {
        check_slot_name(slot)?;
    }
    let slot_flag = options
        .slot
        .as_deref()
        .map(|slot| format!(" --slot {slot}"))
        .unwrap_or_default();
    match (options.member, options.slot.as_deref(), options.quarantined) {
        (_, None, true) => Err(CliError::Usage(
            "--quarantined needs --slot <slot>: `stratum workspace list` shows the quarantined \
             slots"
                .to_owned(),
        )),
        (None, _, false) => Err(CliError::Usage(
            "name the member whose workspace is wiped, or pass --slot <slot> --quarantined for a \
             quarantined slot"
                .to_owned(),
        )),
        (Some(member), slot, quarantined) => Ok(WipeTarget {
            path: format!("{MEMBERS}/{}/wipe-workspace", member.to_hex()),
            subject: match (slot, quarantined) {
                (Some(slot), true) => format!("quarantined {slot}, which names {member}"),
                (Some(slot), false) => format!("workspace {slot} of {member}"),
                (None, _) => format!("the workspace of {member}"),
            },
            retry_flags: format!(
                "{slot_flag}{}",
                if quarantined { " --quarantined" } else { "" }
            ),
        }),
        (None, Some(slot), true) => Ok(WipeTarget {
            path: format!("{SLOTS}/{slot}/wipe"),
            subject: format!("quarantined {slot}, whoever its marker names"),
            retry_flags: format!("{slot_flag} --quarantined"),
        }),
    }
}

/// Refuses a slot name outside the host script's grammar, `slot` and one to
/// three digits, before it is put into a request path.
fn check_slot_name(slot: &str) -> Result<(), CliError> {
    let digits = slot.strip_prefix("slot").unwrap_or("");
    if (1..=3).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(());
    }
    Err(CliError::Usage(format!(
        "{slot:?} is not a slot name: a slot is `slot` and one to three digits, such as slot0"
    )))
}

/// `GET /api/v1/workspace/slots`.
fn read_slots(client: &Client, key: &NostrSecretKey) -> Result<(SlotListResponse, Json), CliError> {
    client.get(SLOTS, Some(key))?.into_json()
}

/// The error envelope of a slot route, read for the entries that blocked a
/// wipe. Each is a [`WipeBlockedEntry`], not the `path` and `message` of a
/// validation error, so the shared envelope does not read it.
#[derive(Debug, Deserialize)]
struct BlockedEnvelope {
    error: BlockedDetail,
}

/// The body of [`BlockedEnvelope`].
#[derive(Debug, Deserialize)]
struct BlockedDetail {
    code: String,
    message: String,
    #[serde(default)]
    errors: Vec<WipeBlockedEntry>,
}

/// Parses a slot route's 2xx answer, or turns a refusal into its error. A
/// `workspace_wipe_incomplete` refusal carries each blocked entry as a
/// `path: reason` detail; every other refusal is read as on any route.
fn slot_answer<T: serde::de::DeserializeOwned>(response: Response) -> Result<(T, Json), CliError> {
    if (200..300).contains(&response.status) {
        return response.into_json();
    }
    if let Ok(envelope) = serde_json::from_slice::<BlockedEnvelope>(&response.body) {
        if envelope.error.code == ErrorCode::WORKSPACE_WIPE_INCOMPLETE.as_str() {
            return Err(CliError::Server {
                status: response.status,
                code: envelope.error.code,
                message: sanitize(&envelope.error.message),
                details: envelope
                    .error
                    .errors
                    .iter()
                    .map(|entry| sanitize(&format!("{}: {}", entry.path, entry.reason)))
                    .collect(),
            });
        }
    }
    Err(response.into_error())
}

/// A marker's owner and generation, for one line.
fn describe_marker(marker: &MarkerView) -> String {
    format!("{} generation {}", marker.owner.to_hex(), marker.generation)
}

/// The one line of `workspace list` for a slot.
fn describe_slot(entry: &SlotEntry) -> String {
    let dash = || "-".to_owned();
    let mut line = format!(
        "{}  {}  owner {}  generation {}  usable {}",
        sanitize(&entry.slot),
        entry.state,
        entry.owner.map_or_else(dash, |owner| owner.to_string()),
        entry.generation.map_or_else(dash, |g| g.to_string()),
        entry
            .usable_bytes
            .map_or_else(dash, |bytes| format!("{bytes} bytes")),
    );
    if let Some(quarantine) = &entry.quarantine {
        let _ = write!(
            line,
            "  quarantined: {} (marker then: {})",
            sanitize(&quarantine.cause),
            quarantine
                .marker
                .as_ref()
                .map_or_else(dash, describe_marker)
        );
    }
    match &entry.runner {
        None => line.push_str("  runner: not read since the node started"),
        Some(runner) => {
            let _ = write!(
                line,
                "  runner marker {}  problem {}",
                runner.marker.as_ref().map_or_else(dash, describe_marker),
                runner.problem.as_deref().map_or_else(dash, sanitize),
            );
            if runner.wiping {
                line.push_str("  wiping");
            }
        }
    }
    if entry.wipe_begun {
        line.push_str("  wipe begun");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_in_the_retry_line_is_one_shell_word() {
        assert_eq!(shell_quote("plain"), "'plain'");
        assert_eq!(shell_quote("two words"), "'two words'");
        assert_eq!(shell_quote("$HOME `id` \"q\""), "'$HOME `id` \"q\"'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn the_release_question_names_the_member_the_purge_time_and_what_is_kept() {
        assert_eq!(
            release_question(&member(), Some(UnixTime::from_secs(1_767_225_600))),
            format!(
                "This deletes {}'s workspace files now (purge not before unix time \
                 1767225600). Pod data is kept until `stratumd purge`. This cannot be undone.",
                member()
            )
        );
        assert!(release_question(&member(), None).contains("no purge time recorded"));
    }

    fn member() -> DidNostr {
        DidNostr::from_hex("79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
            .expect("key")
    }

    /// A wipe of a slot that waits for one.
    fn pending(member: Option<DidNostr>, slot: Option<&str>) -> WipeWorkspaceOptions {
        WipeWorkspaceOptions {
            member,
            slot: slot.map(str::to_owned),
            quarantined: false,
            operation_id: None,
            confirmation: Confirmation::Assumed,
        }
    }

    /// A wipe of a quarantined slot.
    fn quarantined(member: Option<DidNostr>, slot: Option<&str>) -> WipeWorkspaceOptions {
        WipeWorkspaceOptions {
            quarantined: true,
            ..pending(member, slot)
        }
    }

    #[test]
    fn e3b_29_each_form_of_the_wipe_has_its_route_and_retry_flags() {
        let pk = member().to_hex();
        let target = wipe_target(&pending(Some(member()), None)).expect("member");
        assert_eq!(target.path, format!("/api/v1/members/{pk}/wipe-workspace"));
        assert_eq!(target.retry_flags, "");

        let target = wipe_target(&pending(Some(member()), Some("slot1"))).expect("slot");
        assert_eq!(target.path, format!("/api/v1/members/{pk}/wipe-workspace"));
        assert_eq!(target.retry_flags, " --slot slot1");

        let target = wipe_target(&quarantined(Some(member()), Some("slot1"))).expect("quarantined");
        assert_eq!(target.path, format!("/api/v1/members/{pk}/wipe-workspace"));
        assert_eq!(target.retry_flags, " --slot slot1 --quarantined");

        let target = wipe_target(&quarantined(None, Some("slot12"))).expect("slot route");
        assert_eq!(target.path, "/api/v1/workspace/slots/slot12/wipe");
        assert_eq!(target.retry_flags, " --slot slot12 --quarantined");
    }

    #[test]
    fn e3b_29_a_wipe_that_names_nothing_to_wipe_is_a_usage_error() {
        for bad in [
            pending(None, None),
            pending(None, Some("slot1")),
            quarantined(None, None),
            quarantined(Some(member()), None),
        ] {
            let err = wipe_target(&bad).err().expect("refused");
            assert_eq!(err.exit_code(), exit::USAGE, "{bad:?}");
        }
    }

    #[test]
    fn e3b_29_a_slot_name_is_slot_and_one_to_three_digits() {
        for good in ["slot0", "slot12", "slot999"] {
            assert!(check_slot_name(good).is_ok(), "{good}");
        }
        for bad in [
            "", "slot", "slot1000", "slot-1", "slot1/..", "Slot1", "slot 1", "../slot1", "slot１",
        ] {
            assert!(check_slot_name(bad).is_err(), "{bad:?}");
            assert!(
                wipe_target(&quarantined(None, Some(bad))).is_err(),
                "{bad:?} never reaches a request path"
            );
        }
    }
}
