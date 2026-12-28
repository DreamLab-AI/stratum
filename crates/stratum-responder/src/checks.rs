//! The checks before the claim, in the contract's order, and again after the
//! work (AR18). The first failing check wins.

use nostr_bbs_core::coordinate::parse_coordinate;
use nostr_bbs_core::event::{verify_event_strict, NostrEvent};
use nostr_bbs_core::governance::KIND_PANEL_DEFINITION;
use nostr_bbs_core::{
    agent_column, fold_board_cards, fold_cards, parse_agent_intent, parse_coord,
    quoted_request_text, AgentColumn, AgentColumnRefusal, IntentRefusal, KanbanBoard, KanbanCard,
    AGENT_COL_TAG, CARD_VERSION_TAG, KIND_AGENT_INTENT, KIND_KANBAN_BOARD, KIND_KANBAN_CARD,
    MAX_REQUEST_TEXT_CHARS, PROMPT_TAG,
};
use serde::Deserialize;
use serde_json::Value;

use crate::refusal::Refusal;
use crate::text::{
    digest_of, has_visible_text, is_plain, is_refused_request_char, keeps_to_its_quotation,
};
use crate::traits::{ForumView, Gate, LookupError};

/// The longest card title, `d` tag, column id or zone, in Unicode scalar
/// values (AR25).
const MAX_NAME_CHARS: usize = 200;
// The kit's builder holds the title, the card id and the column to its own
// limit. A longer one here would be refused only after the claim.
const _: () = assert!(
    MAX_NAME_CHARS <= MAX_REQUEST_TEXT_CHARS,
    "the kit's request builder takes less text than AR25 allows"
);
/// The longest card text given to the worker, in bytes.
const MAX_DESCRIPTION_BYTES: usize = 65_536;
/// The longest instructions a worker is given.
const MAX_INSTRUCTIONS_BYTES: usize = 65_536;
/// How far ahead of the clock an intent may be dated.
const MAX_SKEW_SECS: u64 = 60;

/// A well-formed, verified intent.
#[derive(Debug)]
pub(crate) struct Intent {
    pub(crate) id: String,
    pub(crate) signer: String,
    pub(crate) created_at: u64,
    /// The NIP-40 `expiration` of the intent, if it has one.
    expires: Option<u64>,
    pub(crate) p: String,
    pub(crate) actor: String,
    pub(crate) card_author: String,
    pub(crate) board: String,
    pub(crate) card_d: String,
    /// The id of the card version the person dispatched.
    card_version: String,
    pub(crate) prompt: String,
    zones: Vec<Vec<String>>,
    pub(crate) signed: Signed,
    /// What the kit's reader found wrong with the agent (AR4) or the prompt
    /// (AR13). Each is refused in its own place, under its own code.
    left: Option<IntentRefusal>,
}

/// An intent's content: a `kanban_card_task` object with the person's
/// instructions and nothing else, so nothing of the card.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Signed {
    #[serde(rename = "type")]
    kind: String,
    pub(crate) instructions: String,
}

/// AR3's content.
fn read_content(content: &str) -> Result<Signed, Refusal> {
    // The derived reader would also take an array of the fields in order.
    if !serde_json::from_str::<Value>(content).is_ok_and(|value| value.is_object()) {
        return Err(Refusal::BadIntent);
    }
    serde_json::from_str::<Signed>(content)
        .ok()
        .filter(|signed| {
            signed.kind == "kanban_card_task" && signed.instructions.len() <= MAX_INSTRUCTIONS_BYTES
        })
        .ok_or(Refusal::BadIntent)
}

/// The forum's state as one run of the checks found it.
#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) board_id: String,
    pub(crate) card: KanbanCard,
    /// The event `card` was read from, which the kit's request builder takes.
    pub(crate) card_event: NostrEvent,
    pub(crate) approval_column: String,
}

/// The value of the one tag `name`. Two are refused, not resolved.
fn only<'a>(event: &'a NostrEvent, name: &str) -> Result<&'a str, Refusal> {
    let mut tags = event
        .tags
        .iter()
        .filter(|tag| tag.first().is_some_and(|n| n == name));
    match (tags.next(), tags.next()) {
        (Some(tag), None) => tag
            .get(1)
            .filter(|value| !value.is_empty())
            .map(String::as_str)
            .ok_or(Refusal::BadIntent),
        _ => Err(Refusal::BadIntent),
    }
}

fn zone_tags(event: &NostrEvent) -> Vec<Vec<String>> {
    event
        .tags
        .iter()
        .filter(|tag| tag.first().is_some_and(|n| n == "zone"))
        .cloned()
        .collect()
}

/// The optional `expiration` tag: at most one, in plain decimal digits.
fn expiration(event: &NostrEvent) -> Result<Option<u64>, Refusal> {
    if !event
        .tags
        .iter()
        .any(|tag| tag.first().is_some_and(|n| n == "expiration"))
    {
        return Ok(None);
    }
    let value = only(event, "expiration")?;
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Refusal::BadIntent);
    }
    value.parse().map(Some).map_err(|_| Refusal::BadIntent)
}

/// AR3. The kit's reader ([`parse_agent_intent`]) and the responder's own
/// rules both have to pass.
///
/// The kit's reader stops at the first thing it refuses. When that is the
/// agent or the prompt, the contract refuses the intent later and under
/// another code (AR4, AR13), so it is noted here and the responder's own rules
/// still run. Such an intent is refused at the latest in that later place: the
/// kit has not read its `d`, and it never reaches the claim.
pub(crate) fn read_intent(event: &NostrEvent) -> Result<Intent, Refusal> {
    if event.kind != KIND_AGENT_INTENT || verify_event_strict(event).is_err() {
        return Err(Refusal::BadIntent);
    }
    let left = match parse_agent_intent(event) {
        // Each dispatch has an address of its own: an intent without the `d`
        // the kit derives would be replaced at the relay by the person's next.
        Ok(read) if read.d_tag.is_none() => return Err(Refusal::BadIntent),
        Ok(_) => None,
        Err(refusal @ (IntentRefusal::Agent | IntentRefusal::Prompt)) => Some(refusal),
        Err(_) => return Err(Refusal::BadIntent),
    };
    let card_d = only(event, "card_d")?;
    let board = only(event, "board")?;
    if parse_coord(board).is_none_or(|(kind, _, _)| kind != KIND_KANBAN_BOARD) {
        return Err(Refusal::BadIntent);
    }
    let card_author = match parse_coord(only(event, "a")?) {
        Some((KIND_KANBAN_CARD, author, d)) if d == card_d => author,
        _ => return Err(Refusal::BadIntent),
    };
    Ok(Intent {
        id: event.id.clone(),
        signer: event.pubkey.clone(),
        created_at: event.created_at,
        expires: expiration(event)?,
        p: only(event, "p")?.to_owned(),
        actor: only(event, "actor")?.to_owned(),
        card_author: card_author.to_owned(),
        board: board.to_owned(),
        card_d: card_d.to_owned(),
        card_version: only(event, CARD_VERSION_TAG)?.to_owned(),
        prompt: only(event, PROMPT_TAG)?.to_owned(),
        zones: zone_tags(event),
        signed: read_content(&event.content)?,
        left,
    })
}

pub(crate) fn unavailable(error: LookupError) -> Refusal {
    Refusal::Unavailable(error.0)
}

/// AR2.
pub(crate) async fn gates_enforce(forum: &impl ForumView) -> Result<(), Refusal> {
    let gates = forum.gates().await.map_err(unavailable)?;
    if gates.panel_binding != Gate::Enforcing || gates.kanban_approval != Gate::Enforcing {
        return Err(Refusal::GatesNotEnforcing);
    }
    Ok(())
}

/// AR4.
pub(crate) fn targets(intent: &Intent, agent: &str, signer_key: &str) -> Result<(), Refusal> {
    if intent.p != agent
        || intent.actor != agent
        || signer_key != agent
        || intent.left == Some(IntentRefusal::Agent)
    {
        return Err(Refusal::WrongTarget);
    }
    Ok(())
}

/// AR5.
pub(crate) fn in_date(intent: &Intent, now: u64, max_age: u64) -> Result<(), Refusal> {
    if intent.created_at > now.saturating_add(MAX_SKEW_SECS)
        || now.saturating_sub(intent.created_at) > max_age
        || intent.expires.is_some_and(|at| now >= at)
    {
        return Err(Refusal::OutOfDate);
    }
    Ok(())
}

/// The board event, when it is the one asked for and verifies.
fn verified_board(event: NostrEvent, coordinate: &str) -> Option<(NostrEvent, KanbanBoard)> {
    if verify_event_strict(&event).is_err() {
        return None;
    }
    let board = KanbanBoard::from_event(&event)?;
    (board.coord() == coordinate).then_some((event, board))
}

/// AR8's second half: a panel an operator, not the agent, wrote.
fn bound_to_another(panel: Option<&str>, agent: &str) -> bool {
    panel
        .and_then(|address| parse_coordinate(address).ok())
        .is_some_and(|panel| {
            panel.kind == KIND_PANEL_DEFINITION && panel.pubkey != agent && !panel.d.is_empty()
        })
}

/// AR8: the agent is registered and active, bound to an operator's panel and
/// not an admin.
pub(crate) async fn agent_stands(forum: &impl ForumView, agent: &str) -> Result<(), Refusal> {
    let row = forum
        .agent(agent)
        .await
        .map_err(unavailable)?
        .filter(|row| row.active)
        .ok_or(Refusal::AgentNotActive)?;
    if !bound_to_another(row.panel_address.as_deref(), agent) {
        return Err(Refusal::AgentNotBound);
    }
    if forum.is_admin(agent).await.map_err(unavailable)? {
        return Err(Refusal::AgentIsAdmin);
    }
    Ok(())
}

/// AR9: only a forum admin sets up an agent column, so the board's author is
/// one now and is not the agent. What the board says about its author is not
/// asked. `coordinate` is the board's, and names that author.
pub(crate) async fn author_stands(
    forum: &impl ForumView,
    coordinate: &str,
    agent: &str,
) -> Result<(), Refusal> {
    let (_, author, _) = parse_coord(coordinate).ok_or(Refusal::BoardNotBinding)?;
    if author == agent || !forum.is_admin(author).await.map_err(unavailable)? {
        return Err(Refusal::BoardNotBinding);
    }
    Ok(())
}

/// AR9: the prompt reference of the one `agent_col` for `column`, which names
/// `agent`. A tag without one gives an empty reference, which no intent carries.
fn binding<'a>(event: &'a NostrEvent, column: &str, agent: &str) -> Option<&'a str> {
    let mut tags = event.tags.iter().filter(|tag| {
        tag.first().is_some_and(|n| n == AGENT_COL_TAG) && tag.get(1).is_some_and(|c| c == column)
    });
    match (tags.next(), tags.next()) {
        (Some(tag), None) if tag.get(2).is_some_and(|a| a == agent) => {
            Some(tag.get(3).map_or("", String::as_str))
        }
        _ => None,
    }
}

/// AR10.
fn column_after<'a>(board: &'a KanbanBoard, column: &str) -> Option<&'a str> {
    let position = board.columns.iter().position(|c| c.id == column)?;
    let next = &board.columns.get(position + 1)?.id;
    (next != column && board.column_needs_approval(next)).then_some(next.as_str())
}

/// What the kit's reader of an agent column ([`agent_column`]) says of the
/// card's column, asked with what AR8 and AR9 have just established: the
/// agent is registered and is no admin, and the board's author is one. Of any
/// other key it is told nothing, which it reads as a refusal.
fn kit_column(
    board_event: &NostrEvent,
    board: &KanbanBoard,
    column: &str,
    agent: &str,
) -> Result<Option<AgentColumn>, AgentColumnRefusal> {
    let is_admin = |key: &str| {
        if key == board.pubkey {
            Some(true)
        } else if key == agent {
            Some(false)
        } else {
            None
        }
    };
    agent_column(board_event, column, true, |key| key == agent, is_admin)
}

/// AR9 by the kit's reader: whether it finds no agent column for this agent.
/// What it says of the next column and of the prompt is AR10's and AR13's.
fn kit_binds_another(kit: &Result<Option<AgentColumn>, AgentColumnRefusal>, agent: &str) -> bool {
    match kit {
        Ok(Some(found)) => found.agent != agent,
        Err(
            AgentColumnRefusal::AmbiguousColumns
            | AgentColumnRefusal::NoApprovalColumn
            | AgentColumnRefusal::Prompt,
        ) => false,
        Ok(None) | Err(_) => true,
    }
}

/// The card as its verified versions have it.
struct Versions {
    current_event: NostrEvent,
    /// The kit's fold over the board's own versions that verify.
    current: KanbanCard,
    /// The column of the version the person dispatched, if it is one of them.
    dispatched_column: Option<String>,
}

/// The card's current version, by the kit's fold of the versions the board
/// holds ([`fold_board_cards`]): those that name the board and carry its zone.
///
/// A version that names the board with another zone, or none, is not one of
/// the board's cards. If one of those would be current by the bare fold, the
/// card is not what a reader of the board is shown and there is no answer.
fn read_versions(
    events: Vec<NostrEvent>,
    board: &KanbanBoard,
    intent: &Intent,
) -> Option<Versions> {
    let verified: Vec<(NostrEvent, KanbanCard)> = events
        .into_iter()
        .filter(|event| verify_event_strict(event).is_ok())
        .filter_map(|event| KanbanCard::from_event(&event).map(|card| (event, card)))
        .filter(|(_, card)| card.board == intent.board && card.d_tag == intent.card_d)
        .collect();
    let cards = || verified.iter().map(|(_, card)| card.clone());
    let id = fold_board_cards(board, cards()).pop()?.id;
    if fold_cards(cards()).pop()?.id != id {
        return None;
    }
    let dispatched_column = verified
        .iter()
        .find(|(_, card)| card.id == intent.card_version)
        .map(|(_, card)| card.column.clone());
    let (current_event, current) = verified.into_iter().find(|(_, card)| card.id == id)?;
    Some(Versions {
        current_event,
        current,
        dispatched_column,
    })
}

/// AR6 to AR13 (without the prompt's bytes) on the forum's present state.
pub(crate) async fn inspect(
    forum: &impl ForumView,
    intent: &Intent,
    agent: &str,
) -> Result<Snapshot, Refusal> {
    // AR6.
    let signer_row = forum.agent(&intent.signer).await.map_err(unavailable)?;
    if intent.signer == agent || signer_row.is_some() {
        return Err(Refusal::NotAPerson);
    }
    // AR7. A board that is missing or does not verify has no zone to ask
    // about; AR9 refuses it.
    let board = forum
        .board(&intent.board)
        .await
        .map_err(unavailable)?
        .and_then(|event| verified_board(event, &intent.board));
    if let Some((_, board)) = &board {
        let may = forum
            .may_write(&intent.signer, board.zone.as_deref())
            .await
            .map_err(unavailable)?;
        if !may {
            return Err(Refusal::NotPermitted);
        }
    }
    // AR8.
    agent_stands(forum, agent).await?;
    // AR9. The card's column is the one of the version the person dispatched.
    // The board's author is asked about first: that needs no card.
    let (board_event, board) = board.ok_or(Refusal::BoardNotBinding)?;
    author_stands(forum, &intent.board, agent).await?;
    let versions = forum
        .card_versions(&intent.board, &intent.card_d)
        .await
        .map_err(unavailable)?;
    let Versions {
        current_event: card_event,
        current: card,
        dispatched_column,
    } = read_versions(versions, &board, intent).ok_or(Refusal::CardChanged)?;
    let column = dispatched_column.as_deref().unwrap_or(&card.column);
    let prompt = binding(&board_event, column, agent).ok_or(Refusal::BoardNotBinding)?;
    // The kit's own reader of the column has to agree at each step: a
    // person's client takes a result only from a column that reader accepts.
    let kit = kit_column(&board_event, &board, column, agent);
    if kit_binds_another(&kit, agent) {
        return Err(Refusal::BoardNotBinding);
    }
    // AR10.
    let approval_column = column_after(&board, column)
        .ok_or(Refusal::NoApprovalColumn)?
        .to_owned();
    if !matches!(&kit, Ok(Some(found)) if found.approval_column == approval_column)
        && !matches!(kit, Err(AgentColumnRefusal::Prompt))
    {
        return Err(Refusal::NoApprovalColumn);
    }
    // AR11.
    if card.deleted
        || card.pending_move.is_some()
        || card.pubkey != intent.card_author
        || card.id != intent.card_version
    {
        return Err(Refusal::CardChanged);
    }
    // The kit writes no request for a card encrypted to its zone.
    if card_event
        .tags
        .iter()
        .any(|tag| tag.first().is_some_and(|n| n == "zk"))
    {
        return Err(Refusal::EncryptedCard);
    }
    // AR25.
    readable(&board, &card, &approval_column)?;
    if card.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Refusal::CardTooLarge);
    }
    // AR12.
    let zones = zone_tags(&board_event);
    if zones.len() != 1
        || zones[0].get(1).is_none_or(String::is_empty)
        || zone_tags(&card_event) != zones
        || intent.zones != zones
    {
        return Err(Refusal::ZoneMismatch);
    }
    // AR13, but for the bytes. The last condition is a second check today:
    // of the kit's refusals of a column, those of its place and of its next
    // column were answered at AR9 and AR10, and the one of its prompt is a
    // reference `digest_of` refuses too. It is here for a kit that comes to
    // refuse a column for a reason the responder does not know.
    if prompt != intent.prompt
        || digest_of(&intent.prompt).is_none()
        || intent.left == Some(IntentRefusal::Prompt)
        || kit.is_err()
    {
        return Err(Refusal::PromptMismatch);
    }
    Ok(Snapshot {
        board_id: board_event.id,
        card,
        card_event,
        approval_column,
    })
}

/// AR25: the title, the card and column ids, and the other text the kit's
/// request copies into what the approver reads. The references are held to
/// AR13's limits instead. The kit's own rule for the three texts its builder
/// quotes ([`quoted_request_text`]) is asked last, so that what the builder
/// would refuse after the claim is refused before it.
fn readable(board: &KanbanBoard, card: &KanbanCard, approval_column: &str) -> Result<(), Refusal> {
    let zone = card.zone.as_deref().unwrap_or_default();
    let names: Vec<&str> = [card.title.as_str(), &card.d_tag]
        .into_iter()
        .chain(board.columns.iter().map(|column| column.id.as_str()))
        .collect();
    if names
        .iter()
        .any(|name| name.contains(is_refused_request_char))
        || !names.iter().all(|name| has_visible_text(name))
        || names
            .iter()
            .copied()
            .chain([board.d_tag.as_str(), zone])
            .any(|name| name.chars().count() > MAX_NAME_CHARS)
        || ![card.board.as_str(), zone]
            .iter()
            .all(|text| is_plain(text))
        || !keeps_to_its_quotation(&card.title)
        || !keeps_to_its_quotation(approval_column)
        // A second check today: no text that reaches this line fails the
        // kit's rule, since the lists above are the kit's and stricter. It is
        // here for a kit that comes to refuse more.
        || [card.title.as_str(), &card.d_tag, approval_column]
            .iter()
            .any(|text| quoted_request_text(text).is_err())
    {
        return Err(Refusal::UnsafeText);
    }
    Ok(())
}
